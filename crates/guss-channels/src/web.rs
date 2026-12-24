//! A small authenticated HTTP API so another app can talk to Guss - the
//! Friday widget calls it through Friday's backend (the token never
//! reaches a browser). Runs next to the main channel (Telegram etc.), not
//! instead of it, and uses the same orchestrator, so a sale typed in the
//! widget lands in the same ledger as one sent on Telegram.
//!
//! Routes:
//!   GET  /health            - no auth, for uptime checks
//!   GET  /metrics           - message and token totals (Prometheus text)
//!   POST /api/chat          - {conversation_id, text} -> {reply}
//!   GET  /api/report?window=day|week|month -> {reply}
//!   GET  /api/voids          - void requests waiting for a decision
//!   POST /api/voids/decide   - {number, approve, actor} -> {reply}
//!   POST /api/notify         - {telegram_id, text}: Friday tells one
//!                              linked person something (a claim waiting
//!                              for them, a decision on theirs) -> 204
//!
//! `actor` ({id, name, role}: owner | manager | staff) says which Friday
//! person is asking; Friday's kernel sets it from the signed-in user, so
//! the chain of command applies in the widget as on Telegram. Without it
//! (older Friday) Guss acts as the owner.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use guss_core::domain::SourceChannel;
use guss_core::people::{Actor, Role};
use guss_core::store::{Store, TimeWindow};
use guss_llm::LlmProvider;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::orchestrator::Orchestrator;

const MAX_CONCURRENT: usize = 4;
const MAX_TEXT: usize = 2000;
const MAX_CONVERSATION_ID: usize = 128;

pub struct WebConfig {
    /// Shared secret; requests must send `Authorization: Bearer <token>`.
    pub token: String,
    pub listen_addr: String,
    /// Sends Friday's notices; None when Guss has no Telegram bot.
    pub notifier: Option<Arc<dyn Notifier>>,
}

/// Delivers one message to one person on the channel (Telegram today).
#[async_trait::async_trait]
pub trait Notifier: Send + Sync {
    /// `silent`: arrives without a sound (Friday's quiet hours).
    async fn send_to(&self, telegram_id: i64, text: String, silent: bool) -> Result<(), String>;
}

struct AppState<P: LlmProvider, S: Store> {
    orchestrator: Arc<Orchestrator<P, S>>,
    token: String,
    semaphore: Arc<Semaphore>,
    notifier: Option<Arc<dyn Notifier>>,
}

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn router<P, S>(
    orchestrator: Arc<Orchestrator<P, S>>,
    token: String,
    notifier: Option<Arc<dyn Notifier>>,
) -> Router
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let state = Arc::new(AppState {
        orchestrator,
        token,
        semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT)),
        notifier,
    });
    Router::new()
        .route("/health", get(health::<P, S>))
        .route("/metrics", get(metrics::<P, S>))
        .route("/api/chat", post(chat::<P, S>))
        .route("/api/report", get(report::<P, S>))
        .route("/api/voids", get(voids::<P, S>))
        .route("/api/voids/decide", post(decide::<P, S>))
        .route("/api/notify", post(notify::<P, S>))
        .route("/api/access-changed", post(access_changed::<P, S>))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(state)
}

pub async fn run<P, S>(
    orchestrator: Arc<Orchestrator<P, S>>,
    config: WebConfig,
) -> Result<(), WebError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let app = router(orchestrator, config.token, config.notifier);
    tracing::info!(listen_addr = %config.listen_addr, "web API starting");
    let listener = tokio::net::TcpListener::bind(&config.listen_addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Constant-time comparison so the token can't be guessed byte by byte
/// from response timing.
fn token_ok(expected: &str, headers: &HeaderMap) -> bool {
    let Some(given) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Serialize)]
struct Reply {
    reply: String,
}

#[derive(Deserialize)]
struct ActorIn {
    id: String,
    name: String,
    role: String,
}

impl ActorIn {
    /// Only Friday's own ids, so a caller can't pose as a Telegram user.
    fn into_actor(self) -> Option<Actor> {
        let role = Role::parse(&self.role)?;
        let id = self.id.trim();
        if !id.starts_with("friday:") || id.len() > 128 {
            return None;
        }
        Some(Actor::new(
            id,
            self.name.trim().chars().take(80).collect::<String>(),
            role,
        ))
    }
}

async fn voids<P, S>(State(state): State<Arc<AppState<P, S>>>, headers: HeaderMap) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    match state.orchestrator.pending_void_list().await {
        Ok(requests) => Json(serde_json::json!({ "requests": requests })).into_response(),
        Err(e) => error(
            StatusCode::BAD_GATEWAY,
            &e.user_message(&state.orchestrator.business().language),
        ),
    }
}

#[derive(Deserialize)]
struct DecideReq {
    number: i64,
    approve: bool,
    actor: ActorIn,
}

async fn decide<P, S>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
    Json(req): Json<DecideReq>,
) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let Some(actor) = req.actor.into_actor() else {
        return error(
            StatusCode::BAD_REQUEST,
            "actor: friday:<id>, a name, and role owner, manager or staff",
        );
    };
    // Telegram notices about the decision aren't sent from here; the
    // person who asked sees it in /history.
    match state
        .orchestrator
        .decide_void(&actor, req.number, req.approve)
        .await
    {
        Ok(outcome) => Json(Reply {
            reply: outcome.reply,
        })
        .into_response(),
        Err(e) => error(
            StatusCode::BAD_GATEWAY,
            &e.user_message(&state.orchestrator.business().language),
        ),
    }
}

#[derive(Deserialize)]
struct NotifyReq {
    telegram_id: i64,
    text: String,
    #[serde(default)]
    silent: bool,
}

/// Friday's notices to one linked person. Friday picks who (its own
/// Telegram links) and writes the text; Guss only delivers it.
async fn notify<P, S>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
    Json(req): Json<NotifyReq>,
) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let text = req.text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT || req.telegram_id <= 0 {
        return error(
            StatusCode::BAD_REQUEST,
            "a telegram_id and a text of up to 2000 characters",
        );
    }
    let Some(notifier) = &state.notifier else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Guss has no Telegram bot to send with",
        );
    };
    match notifier
        .send_to(req.telegram_id, text.to_string(), req.silent)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "couldn't deliver a Friday notice");
            error(StatusCode::BAD_GATEWAY, "Telegram didn't take the message")
        }
    }
}

/// Friday: what people here may do changed (an app on or off, a role, a
/// job). Guss reads each person's buttons again on their next message, so
/// it never polls Friday for them. Same service token as /api/notify.
async fn access_changed<P, S>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    crate::telegram::forget_all_packs();
    // Tokens and the people list carry the old roles and access: fetch fresh ones.
    if let Some(f) = state.orchestrator.friday() {
        f.forget_tokens().await;
        f.refresh().await;
    }
    StatusCode::NO_CONTENT.into_response()
}

fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    business: String,
}

async fn health<P: LlmProvider, S: Store>(
    State(state): State<Arc<AppState<P, S>>>,
) -> Json<Health> {
    Json(Health {
        status: "ok",
        business: state.orchestrator.business().name.clone(),
    })
}

/// Behind the token: totals tell how busy the business is.
async fn metrics<P: LlmProvider, S: Store>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
) -> Response {
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    (
        [("content-type", "text/plain; version=0.0.4")],
        state.orchestrator.metrics().render(),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ChatRequest {
    conversation_id: String,
    text: String,
    /// The Friday person asking (see the module docs); None acts as owner.
    #[serde(default)]
    actor: Option<ActorIn>,
}

async fn chat<P, S>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
    Json(req): Json<ChatRequest>,
) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let text = req.text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT {
        return error(StatusCode::BAD_REQUEST, "text must be 1 to 2000 characters");
    }
    let id = req.conversation_id.trim();
    if id.is_empty()
        || id.len() > MAX_CONVERSATION_ID
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':')
    {
        return error(
            StatusCode::BAD_REQUEST,
            "conversation_id: up to 128 letters, digits, - _ :",
        );
    }
    let Ok(_permit) = state.semaphore.clone().try_acquire_owned() else {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "Guss is busy, try again in a moment",
        );
    };
    let actor = match req.actor {
        Some(a) => match a.into_actor() {
            Some(actor) => actor,
            None => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "actor: friday:<id>, a name, and role owner, manager or staff",
                );
            }
        },
        None => Actor::owner("web"),
    };
    match state
        .orchestrator
        .handle_message_as(&actor, &format!("web:{id}"), SourceChannel::Web, text)
        .await
    {
        Ok(reply) => Json(Reply { reply }).into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "web chat failed");
            let message = e.user_message(&state.orchestrator.business().language);
            error(StatusCode::BAD_GATEWAY, &message)
        }
    }
}

#[derive(Deserialize)]
struct ReportQuery {
    window: Option<String>,
    /// Who asked, from Friday (`friday:<id>`, name, role), so staff see
    /// their own report; missing = the whole shop (an older Friday).
    actor_id: Option<String>,
    actor_name: Option<String>,
    actor_role: Option<String>,
}

async fn report<P, S>(
    State(state): State<Arc<AppState<P, S>>>,
    headers: HeaderMap,
    Query(q): Query<ReportQuery>,
) -> Response
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if !token_ok(&state.token, &headers) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    let Some(window) = TimeWindow::parse(q.window.as_deref().unwrap_or("day")) else {
        return error(
            StatusCode::BAD_REQUEST,
            "window must be day, week, month, quarter, last_week or last_month",
        );
    };
    let actor = match (q.actor_id, q.actor_role) {
        (Some(id), Some(role)) => {
            let asked = ActorIn {
                id,
                name: q.actor_name.unwrap_or_default(),
                role,
            };
            match asked.into_actor() {
                Some(actor) => actor,
                None => {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "actor: friday:<id>, a name, and role owner, manager or staff",
                    );
                }
            }
        }
        _ => Actor::owner("web"),
    };
    match state.orchestrator.handle_report_for(&actor, window).await {
        Ok(reply) => Json(Reply { reply }).into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "web report failed");
            error(
                StatusCode::BAD_GATEWAY,
                "Guss couldn't build that report right now",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", v.parse().unwrap());
        h
    }

    #[test]
    fn actors_must_be_friday_people_with_a_known_role() {
        let actor = |id: &str, role: &str| {
            ActorIn {
                id: id.into(),
                name: "Mary".into(),
                role: role.into(),
            }
            .into_actor()
        };
        let mary = actor("friday:u1", "staff").unwrap();
        assert_eq!((mary.id.as_str(), mary.role), ("friday:u1", Role::Staff));
        assert_eq!(actor("friday:u2", "manager").unwrap().role, Role::Manager);
        // No posing as a Telegram user, no made-up roles.
        assert!(actor("telegram:7", "owner").is_none());
        assert!(actor("friday:u1", "admin").is_none());
        assert!(actor("friday:u1", "viewer").is_none());
    }

    #[test]
    fn token_check() {
        assert!(token_ok("s3cret", &headers("Bearer s3cret")));
        assert!(!token_ok("s3cret", &headers("Bearer s3creT")));
        assert!(!token_ok("s3cret", &headers("Bearer s3cre")));
        assert!(!token_ok("s3cret", &headers("s3cret")));
        assert!(!token_ok("", &headers("Bearer ")));
        assert!(!token_ok("s3cret", &HeaderMap::new()));
    }
}
