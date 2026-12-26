use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use guss_core::domain::SourceChannel;
use guss_core::people::{Actor, Role};
use guss_core::store::Store;
use guss_llm::LlmProvider;
use guss_scheduler::ReportSink;
use guss_voice::AudioFormat;
use teloxide::RequestError;
use teloxide::prelude::*;
use teloxide::types::{InputFile, UpdateKind};
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::friday::FridayClient;
use crate::orchestrator::{Notify, Orchestrator, Outcome};
use crate::shared::Tenants;
use crate::telegram_ux::{self, Command, TelegramAccess};
use crate::voice_support::VoiceSupport;

/// Delivers scheduled (EOD/weekly/monthly) reports to a fixed Telegram
/// chat - the business owner's own chat with the bot, configured once
/// via GUSS_CHANNEL__TELEGRAM_OWNER_CHAT_ID.
pub struct TelegramReportSink {
    bot: Bot,
    chat_id: ChatId,
}

impl TelegramReportSink {
    pub fn new(bot_token: &str, chat_id: i64) -> Self {
        Self {
            bot: new_bot(bot_token),
            chat_id: ChatId(chat_id),
        }
    }
}

/// Sends Friday's notices (web API /api/notify) to people in their own
/// chat with the bot; a Telegram user's private chat id is their user id.
pub struct TelegramNotifier {
    bot: Bot,
}

impl TelegramNotifier {
    pub fn new(bot_token: &str) -> Self {
        Self {
            bot: new_bot(bot_token),
        }
    }
}

#[async_trait]
impl crate::web::Notifier for TelegramNotifier {
    async fn send_to(&self, telegram_id: i64, text: String, silent: bool) -> Result<(), String> {
        self.bot
            .send_message(ChatId(telegram_id), text)
            .disable_notification(silent)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl ReportSink for TelegramReportSink {
    async fn send_report(&self, text: String) -> Result<(), String> {
        send_text(&self.bot, self.chat_id, &text)
            .await
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Error)]
pub enum TelegramError {
    #[error("Telegram API error: {0}")]
    Api(String),
}

/// How many inbound messages can be processed concurrently. Bounds memory
/// and outbound LLM/TTS calls under a message burst, rather than spawning
/// one task per update unboundedly.
const MAX_CONCURRENT_MESSAGES: usize = 8;

/// Runs the Telegram channel via long polling. Each update is deduplicated
/// by its message id (`Orchestrator::handle_inbound`) before processing,
/// since Telegram can redeliver updates on timeout - and processing is
/// capped at `MAX_CONCURRENT_MESSAGES` concurrent tasks via a semaphore
/// acquired before each spawn, so a burst of messages can't spawn
/// unboundedly many tasks.
const LONG_POLL_SECS: u32 = 30;

// teloxide's default client gives up after 17 s, shorter than the 30 s
// long poll: with a valid token every quiet poll timed out and Guss
// exited and restarted every ~18 s. The client must outlast the poll.
fn new_bot(token: &str) -> Bot {
    let client = teloxide::net::default_reqwest_settings()
        .timeout(Duration::from_secs(u64::from(LONG_POLL_SECS) + 15))
        .build()
        .expect("reqwest client builds with static settings");
    Bot::with_client(token, client)
}

fn is_transient(e: &RequestError) -> bool {
    matches!(
        e,
        RequestError::Network(_) | RequestError::Io(_) | RequestError::RetryAfter(_)
    )
}

fn backoff(failures: u32) -> Duration {
    Duration::from_secs(2u64.saturating_pow(failures.min(5)).min(30))
}

pub async fn run<P, S>(
    orchestrator: Arc<Orchestrator<P, S>>,
    voice: Arc<VoiceSupport>,
    bot_token: &str,
    access: TelegramAccess,
    friday: Option<Arc<FridayClient>>,
) -> Result<(), TelegramError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let bot = new_bot(bot_token);
    tracing::info!("Telegram channel starting (long polling)");
    // Friday's "Link my Telegram" button needs this bot's username.
    if let Some(f) = friday.as_ref() {
        match bot.get_me().await {
            Ok(me) => {
                if let Some(username) = me.user.username.as_deref()
                    && let Err(e) = f.report_bot(username).await
                {
                    tracing::warn!(error = %e, "couldn't tell Friday the bot's username");
                }
            }
            Err(e) => tracing::warn!(error = %e, "couldn't read the bot's username"),
        }
    }
    if access.is_open() {
        tracing::warn!(
            "No Telegram owner or allowed users set: anyone who finds this bot can record entries.              Set GUSS_CHANNEL__TELEGRAM_OWNER_CHAT_ID and/or GUSS_CHANNEL__TELEGRAM_ALLOWED_USER_IDS."
        );
    }
    {
        let business = orchestrator.business();
        telegram_ux::apply_profile(&bot, &business.name, &business.language).await;
    }
    let access = Arc::new(access);

    let bot_for_tasks = bot.clone();
    poll(&bot, move |msg| {
        let orchestrator = orchestrator.clone();
        let voice = voice.clone();
        let bot = bot_for_tasks.clone();
        let access = access.clone();
        let friday = friday.clone();
        async move {
            if let Err(e) = handle_message(&orchestrator, &voice, &bot, &access, friday, msg).await
            {
                tracing::warn!(error = %e, "failed to handle Telegram message");
            }
        }
    })
    .await
}

/// Friday Host's shared Guss: one bot for every business on Friday Cloud
/// that uses it. Who someone is and which business they're in comes from
/// Friday; each business keeps its own books (`shared::Tenants`).
pub async fn run_shared<P, S>(
    tenants: Arc<Tenants<P, S>>,
    voice: Arc<VoiceSupport>,
    bot_token: &str,
) -> Result<(), TelegramError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let bot = new_bot(bot_token);
    tracing::info!("shared Guss: Telegram channel starting (long polling)");
    telegram_ux::apply_profile(&bot, "Friday", "en").await;
    // Only people Friday knows, even when Friday can't be reached.
    let access = Arc::new(TelegramAccess {
        friday_only: true,
        ..TelegramAccess::default()
    });
    let bot_for_tasks = bot.clone();
    poll(&bot, move |msg| {
        let (tenants, voice, access) = (tenants.clone(), voice.clone(), access.clone());
        let bot = bot_for_tasks.clone();
        async move {
            if let Err(e) = handle_shared(&tenants, &voice, &bot, &access, msg).await {
                tracing::warn!(error = %e, "failed to handle a shared Guss message");
            }
        }
    })
    .await
}

/// One message to the shared bot: a Link my Telegram code links them;
/// anyone else goes to their business's Guss, or is told how to link.
async fn handle_shared<P, S>(
    tenants: &Tenants<P, S>,
    voice: &VoiceSupport,
    bot: &Bot,
    access: &TelegramAccess,
    msg: teloxide::types::Message,
) -> Result<(), TelegramError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let user_id = user.id.0 as i64;
    // Before they're linked, their own Telegram language is all we know.
    let language = user.language_code.clone().unwrap_or_else(|| "en".into());
    if !msg.chat.is_private() {
        send_text(
            bot,
            msg.chat.id,
            &telegram_ux::private_chats_only(&language),
        )
        .await?;
        return Ok(());
    }
    if let Some(Command::StartLink(code)) = msg.text().and_then(telegram_ux::parse_command) {
        let reply = match tenants
            .router
            .redeem(&code, user_id, &user.first_name)
            .await
        {
            Ok(redeemed) => {
                tracing::info!(user_id, org = %redeemed.org_id, "shared Guss: linked from Friday");
                tenants.forget_user(user_id).await;
                match tenants.of_user(user_id).await {
                    Ok(Some(t)) => {
                        let b = t.orchestrator.business();
                        let mut reply = linked_reply(
                            &t.friday,
                            user,
                            msg.chat.id.0,
                            &b.language,
                            &b.name,
                            &redeemed.guss_role,
                        )
                        .await;
                        // Now in several businesses: say how to pick one.
                        if let Ok(Some(who)) = tenants.router.whois(user_id).await
                            && who.businesses.len() > 1
                        {
                            reply.push_str("\n\n");
                            reply.push_str(&telegram_ux::switch_hint(
                                &b.language,
                                who.businesses.len(),
                            ));
                        }
                        reply
                    }
                    _ => telegram_ux::linked_failed(&language, "Friday didn't answer; try again"),
                }
            }
            Err(crate::friday::FridayError::Status { body, .. }) => {
                telegram_ux::linked_failed(&language, &friday_reason(&body))
            }
            Err(e) => {
                tracing::warn!(error = %e, "shared Guss: couldn't redeem a link");
                telegram_ux::linked_failed(&language, "Friday didn't answer; try again")
            }
        };
        send_text(bot, msg.chat.id, &reply).await?;
        return Ok(());
    }
    if let Some(Command::Switch(arg)) = msg.text().and_then(telegram_ux::parse_command) {
        return switch_business(tenants, bot, msg.chat.id, user_id, &language, arg).await;
    }
    match tenants.of_user(user_id).await {
        Ok(Some(t)) => {
            handle_message(
                &t.orchestrator,
                voice,
                bot,
                access,
                Some(t.friday.clone()),
                msg,
            )
            .await
        }
        Ok(None) => {
            send_text(bot, msg.chat.id, &telegram_ux::shared_link_first(&language)).await?;
            Ok(())
        }
        Err(e) => {
            tracing::warn!(error = %e, "shared Guss: Friday didn't say who this is");
            send_text(bot, msg.chat.id, &who_failed(&language, &e)).await?;
            Ok(())
        }
    }
}

/// What to say when Friday couldn't say who someone works for: the business
/// is paused (unpaid in Friday Host: Friday answers 402), or Friday is away.
fn who_failed(language: &str, err: &str) -> String {
    if err.contains("answered 402") {
        telegram_ux::business_paused(language)
    } else {
        telegram_ux::friday_unreachable(language)
    }
}

/// /switch on the shared bot: the person's businesses as buttons (current
/// marked), or "/switch <id>" from a button: Friday checks they're linked
/// there and keeps the choice; this process only forgets who they were.
async fn switch_business<P, S>(
    tenants: &Tenants<P, S>,
    bot: &Bot,
    chat: ChatId,
    user_id: i64,
    language: &str,
    arg: Option<String>,
) -> Result<(), TelegramError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    if let Some(org) = arg {
        let reply = match tenants.router.whois_choose(user_id, org.trim()).await {
            Ok(Some(b)) => {
                tenants.forget_user(user_id).await;
                tracing::info!(user_id, org = %b.org_id, "shared Guss: switched business");
                telegram_ux::switched(language, &b.name)
            }
            Ok(None) => telegram_ux::switch_refused(language),
            Err(e) => {
                tracing::warn!(error = %e, "shared Guss: couldn't switch business");
                who_failed(language, &e.to_string())
            }
        };
        return send_text(bot, chat, &reply).await;
    }
    match tenants.router.whois(user_id).await {
        Ok(Some(b)) if b.businesses.len() > 1 => {
            let items: Vec<(String, String)> = b
                .businesses
                .iter()
                .map(|x| {
                    let label = if x.org_id == b.org_id {
                        format!("\u{2713} {}", x.name)
                    } else {
                        x.name.clone()
                    };
                    (label, format!("/switch {}", x.org_id))
                })
                .collect();
            let markup = crate::telegram_menu::keyboard(user_id, &items);
            send_guided(
                bot,
                chat,
                &telegram_ux::switch_pick(language, &b.name),
                Some(markup.into()),
            )
            .await
        }
        Ok(Some(b)) => send_text(bot, chat, &telegram_ux::switch_one(language, &b.name)).await,
        Ok(None) => send_text(bot, chat, &telegram_ux::shared_link_first(language)).await,
        Err(e) => {
            tracing::warn!(error = %e, "shared Guss: Friday didn't say who this is");
            send_text(bot, chat, &who_failed(language, &e.to_string())).await
        }
    }
}

/// What someone sees right after linking from Friday: their buttons as
/// the person they now are (role and jobs from Friday) and what to try.
async fn linked_reply(
    f: &FridayClient,
    user: &teloxide::types::User,
    chat: i64,
    language: &str,
    business_name: &str,
    guss_role: &str,
) -> String {
    let user_id = user.id.0 as i64;
    f.refresh().await;
    tracing::info!(user_id, "linked from Friday");
    forget_packs(chat);
    let role = guss_core::people::Role::parse(guss_role).unwrap_or(Role::Staff);
    let linked = Actor::new(format!("telegram:{user_id}"), user.first_name.clone(), role);
    refresh_packs(Some(f), &linked, chat, language).await;
    telegram_ux::linked_ok(language, business_name, packs_of(chat))
}

/// Long-polls Telegram and runs `handle` on each message (a tapped button
/// becomes one), at most MAX_CONCURRENT_MESSAGES at a time.
async fn poll<F, Fut>(bot: &Bot, handle: F) -> Result<(), TelegramError>
where
    F: Fn(teloxide::types::Message) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_MESSAGES));
    let mut tasks = JoinSet::new();
    let mut offset: i32 = 0;
    let mut failures: u32 = 0;
    loop {
        let updates = match bot
            .get_updates()
            .offset(offset)
            .timeout(LONG_POLL_SECS)
            .await
        {
            Ok(updates) => {
                failures = 0;
                updates
            }
            Err(e) if is_transient(&e) => {
                failures += 1;
                let wait = backoff(failures);
                tracing::warn!(error = %e, retry_in_secs = wait.as_secs(), "Telegram unreachable, retrying");
                tokio::time::sleep(wait).await;
                continue;
            }
            // A wrong token and other API refusals stay fatal, so a bad
            // setting shows up at startup instead of being retried forever.
            Err(e) => return Err(TelegramError::Api(e.to_string())),
        };

        for update in updates {
            offset = offset.max(update.id.0 as i32 + 1);

            let msg = match update.kind {
                UpdateKind::Message(msg) => Some(msg),
                UpdateKind::CallbackQuery(q) => tapped(bot, q).await,
                _ => None,
            };
            if let Some(msg) = msg {
                let permit = semaphore
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("semaphore never closed");
                let task = handle(msg);
                tasks.spawn(async move {
                    let _permit = permit;
                    task.await;
                });
            }
        }

        // Drain finished tasks so the JoinSet doesn't grow unboundedly
        // across polling iterations.
        while tasks.try_join_next().is_some() {}
    }
}

/// "/paylink John": asks Friday for a Paystack page for everything John
/// owes, as the person asking, and leaves a note so friday_sync checks
/// it until John pays (then records "John paid").
/// Asks the shop's till to print or open its drawer (Friday's till jobs).
async fn till_job<P, S>(
    orchestrator: &Orchestrator<P, S>,
    friday: &FridayClient,
    user_id: i64,
    job: serde_json::Value,
    language: &str,
) -> String
where
    P: LlmProvider,
    S: Store,
{
    let token = match friday.token_for(user_id).await {
        Ok(Some(t)) => t,
        _ => return telegram_ux::link_first(language, &orchestrator.business().name),
    };
    match friday.post(&token, "/api/invoicing/pos/jobs", &job).await {
        Ok(v) => telegram_ux::till_job_sent(language, v["register"].as_str().unwrap_or("the till")),
        Err(crate::friday::FridayError::Status { body, .. }) => {
            telegram_ux::till_job_failed(language, &friday_reason(&body))
        }
        Err(crate::friday::FridayError::Forbidden(why)) => {
            telegram_ux::till_job_failed(language, &why)
        }
        Err(e) => {
            tracing::warn!(error = %e, "couldn't send a till job");
            telegram_ux::till_job_failed(language, "Friday didn't answer; try again")
        }
    }
}

async fn pay_link<P, S>(
    orchestrator: &Orchestrator<P, S>,
    friday: &FridayClient,
    actor: &Actor,
    user_id: i64,
    customer: &str,
    language: &str,
) -> Result<String, String>
where
    P: LlmProvider,
    S: Store,
{
    let token = match friday.token_for(user_id).await {
        Ok(Some(t)) => t,
        _ => {
            return Ok(telegram_ux::link_first(
                language,
                &orchestrator.business().name,
            ));
        }
    };
    let reply = match friday
        .post(
            &token,
            "/api/invoicing/pos/debts/paystack-link",
            &serde_json::json!({ "customer_name": customer }),
        )
        .await
    {
        Ok(v) => v,
        Err(crate::friday::FridayError::Status { status: 404, body }) => {
            return Err(telegram_ux::paylink_failed(language, &friday_reason(&body)));
        }
        Err(crate::friday::FridayError::Status { body, .. }) => {
            return Ok(telegram_ux::paylink_failed(language, &friday_reason(&body)));
        }
        Err(crate::friday::FridayError::Forbidden(why)) => {
            return Ok(telegram_ux::paylink_failed(language, &why));
        }
        Err(e) => {
            tracing::warn!(error = %e, "couldn't get a pay link");
            return Ok(telegram_ux::paylink_failed(
                language,
                "Friday didn't answer; try again",
            ));
        }
    };
    let (Some(reference), Some(url)) =
        (reply["reference"].as_str(), reply["redirect_url"].as_str())
    else {
        return Ok(telegram_ux::paylink_failed(
            language,
            "Friday's answer was incomplete",
        ));
    };
    let who = reply["customer"].as_str().unwrap_or(customer);
    let owed = guss_core::money::CurrencyAmount::new(
        reply["owed_cents"].as_i64().unwrap_or(0) as f64 / 100.0,
        reply["currency"].as_str().unwrap_or("KES"),
    );
    if let Err(e) = orchestrator
        .note_pay_link(
            actor,
            &format!("Paystack pay link for {who}: {owed}"),
            reference,
        )
        .await
    {
        tracing::warn!(error = %e, "couldn't keep the pay link note");
    }
    Ok(telegram_ux::paylink_sent(
        language,
        who,
        &owed.to_string(),
        url,
    ))
}

/// A tapped menu button, as the message its person would have typed (None
/// when the button is forged, someone else's, used or stale: see
/// telegram_menu). The tap is acknowledged either way so Telegram stops
/// spinning.
async fn tapped(bot: &Bot, q: teloxide::types::CallbackQuery) -> Option<Message> {
    use teloxide::types::{MediaKind, MediaText, MessageKind};
    let _ = bot.answer_callback_query(q.id.clone()).await;
    let shown = q.message.as_ref()?.regular_message()?.clone();
    let Some(command) = q
        .data
        .as_deref()
        .and_then(|d| crate::telegram_menu::take(q.from.id.0 as i64, d))
    else {
        let _ = send_text(
            bot,
            shown.chat.id,
            &telegram_ux::button_expired(&q.from.language_code.clone().unwrap_or_default()),
        )
        .await;
        return None;
    };
    let mut msg = shown;
    msg.from = Some(q.from);
    let MessageKind::Common(common) = &mut msg.kind else {
        return None;
    };
    common.media_kind = MediaKind::Text(MediaText {
        text: command,
        entities: Vec::new(),
        link_preview_options: None,
    });
    Some(msg)
}

/// Looks a pack write up in Friday and says what it will do, with the
/// action to run on Yes. Err("") when the business doesn't have the app.
async fn prepare_write(
    f: &FridayClient,
    token: &str,
    w: crate::pack_writes::Write,
    actor: &Actor,
) -> Result<(String, serde_json::Value), String> {
    use crate::deliveries::name_key;
    use crate::friday::FridayError;
    use crate::pack_writes::Write;
    use serde_json::json;
    let fail = |app: &str, e: FridayError| match e {
        FridayError::Status { status: 404, .. } => String::new(),
        e => delivery_error(app, e),
    };
    let unit_of = |units: &serde_json::Value, unit: &str| -> Result<serde_json::Value, String> {
        let want = name_key(unit);
        let found: Vec<&serde_json::Value> = units
            .as_array()
            .into_iter()
            .flatten()
            .filter(|u| name_key(u["label"].as_str().unwrap_or("")) == want)
            .collect();
        match found.as_slice() {
            [u] => Ok((*u).clone()),
            [] => Err(format!("No unit {unit} in Friday, Properties.")),
            _ => Err(format!(
                "More than one unit is called {unit}; do it in Friday, Properties."
            )),
        }
    };
    match w {
        Write::Dish { dish, on } => {
            let menu = f
                .get(token, "/api/hospitality/menu")
                .await
                .map_err(|e| fail("Hospitality", e))?;
            let want = name_key(&dish);
            let all: Vec<&serde_json::Value> = menu.as_array().into_iter().flatten().collect();
            let exact: Vec<&&serde_json::Value> = all
                .iter()
                .filter(|m| name_key(m["name"].as_str().unwrap_or("")) == want)
                .collect();
            let starts: Vec<&&serde_json::Value> = all
                .iter()
                .filter(|m| name_key(m["name"].as_str().unwrap_or("")).starts_with(&want))
                .collect();
            let hits = if exact.len() == 1 { exact } else { starts };
            let item = match hits.as_slice() {
                [m] => (**m).clone(),
                [] => return Err(format!("No dish called {dish} on the menu.")),
                more => {
                    let names: Vec<&str> = more.iter().filter_map(|m| m["name"].as_str()).collect();
                    return Err(format!(
                        "More than one dish matches {dish}: {}. Say the full name.",
                        names.join(", ")
                    ));
                }
            };
            let name = item["name"].as_str().unwrap_or(&dish).to_string();
            if item["available"] == on {
                return Err(if on {
                    format!("{name} is already on the menu.")
                } else {
                    format!("{name} is already off the menu.")
                });
            }
            let mut body = item.clone();
            body["available"] = json!(on);
            let q = if on {
                format!("Put {name} back on the menu?")
            } else {
                format!("Mark {name} as finished (off the menu and the website)?")
            };
            Ok((
                q,
                json!({"kind": "dish", "id": item["id"], "name": name, "on": on, "body": body}),
            ))
        }
        Write::Repair { unit, what } => {
            let units = f
                .get(token, "/api/properties/units")
                .await
                .map_err(|e| fail("Properties", e))?;
            let u = unit_of(&units, &unit)?;
            let tenant = u["lease"]["tenant_name"]
                .as_str()
                .unwrap_or(&actor.name)
                .to_string();
            let mut what = what;
            if let Some(c) = what.get(0..1) {
                what = c.to_uppercase() + &what[1..];
            }
            let body = json!({
                "kind": "repair", "unit_id": u["id"], "name": tenant,
                "phone": u["lease"]["tenant_phone"].as_str().unwrap_or(""),
                "note": format!("{what} (logged by {} on Guss)", actor.name),
            });
            Ok((
                format!("Log a repair for {unit}: {what}?"),
                json!({"kind": "repair", "unit": unit, "what": what, "body": body}),
            ))
        }
        Write::RentPaid {
            unit,
            amount_cents,
            method,
        } => {
            let units = f
                .get(token, "/api/properties/units")
                .await
                .map_err(|e| fail("Properties", e))?;
            let u = unit_of(&units, &unit)?;
            if u["lease"].is_null() {
                return Err(format!("{unit} is empty: no tenant to record rent for."));
            }
            let tenant = u["lease"]["tenant_name"]
                .as_str()
                .unwrap_or("the tenant")
                .to_string();
            let bills = f
                .get(token, "/api/invoicing/invoices?source=properties")
                .await
                .map_err(|e| fail("Invoicing", e))?;
            let owed = crate::pack_writes::owed_bills(&u["lease"]["id"], &bills);
            let total: i64 = owed.iter().map(|b| b.1).sum();
            let money = |c: i64| crate::properties::money(c, "KES");
            if total == 0 {
                return Err(format!("{tenant} ({unit}) owes no rent."));
            }
            let Some(pays) = crate::pack_writes::spread(&owed, amount_cents) else {
                return Err(format!(
                    "{tenant} ({unit}) owes {}; record that much or less.",
                    money(total)
                ));
            };
            let how = match method.as_str() {
                "mpesa" => "M-Pesa",
                "bank" => "bank",
                "card" => "card",
                _ => "cash",
            };
            Ok((
                format!(
                    "Record {} rent from {tenant} ({unit}) by {how}? They'll owe {} after.",
                    money(amount_cents),
                    money(total - amount_cents)
                ),
                json!({"kind": "rent", "unit": unit, "tenant": tenant, "method": method,
                       "amount": money(amount_cents), "pays": pays}),
            ))
        }
    }
}

/// Runs a confirmed pack write as the person who said Yes.
async fn do_write(f: &FridayClient, token: &str, a: &serde_json::Value) -> String {
    let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
    match a["kind"].as_str() {
        Some("dish") => {
            let path = format!("/api/hospitality/menu/{}", s("id"));
            let body = serde_json::to_vec(&a["body"]).unwrap_or_default();
            match f.put_bytes(token, &path, "application/json", body).await {
                Ok(_) if a["on"] == true => format!("{} is back on the menu.", s("name")),
                Ok(_) => format!(
                    "{} is off the menu (and the website) until you say it's back on.",
                    s("name")
                ),
                Err(e) => delivery_error(&s("name"), e),
            }
        }
        Some("repair") => match f.post(token, "/api/properties/requests", &a["body"]).await {
            Ok(_) => format!(
                "Logged for {}: {}. It's in Friday, Properties, Requests.",
                s("unit"),
                s("what")
            ),
            Err(e) => delivery_error(&s("unit"), e),
        },
        Some("rent") => {
            let mut done = 0;
            for p in a["pays"].as_array().into_iter().flatten() {
                let (Some(id), Some(cents)) = (p[0].as_str(), p[1].as_i64()) else {
                    continue;
                };
                let body = serde_json::json!({"amount_cents": cents, "method": a["method"]});
                if let Err(e) = f
                    .post(
                        token,
                        &format!("/api/invoicing/invoices/{id}/payments"),
                        &body,
                    )
                    .await
                {
                    // Say what landed, so nothing is recorded twice by trying again.
                    return format!(
                        "{}: recorded {done} of the bills, then {}",
                        s("unit"),
                        delivery_error("rent", e)
                    );
                }
                done += 1;
            }
            format!(
                "Recorded {} rent from {} ({}).",
                s("amount"),
                s("tenant"),
                s("unit")
            )
        }
        _ => "That button has expired. Send it again.".into(),
    }
}

/// Who owes, as /paylink buttons (most owed first); with `typed`, only the
/// names close to it ("did you mean"). No buttons when nobody matches.
async fn who_owes(
    friday: &FridayClient,
    user_id: i64,
    typed: Option<&str>,
    language: &str,
) -> (String, Option<teloxide::types::InlineKeyboardMarkup>) {
    let Ok(Some(token)) = friday.token_for(user_id).await else {
        return (telegram_ux::paylink_usage(language), None);
    };
    let debts = friday
        .get(&token, "/api/invoicing/pos/debts")
        .await
        .unwrap_or_default();
    let rows: Vec<(String, String)> = debts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let name = d["customer"].as_str().filter(|n| !n.is_empty())?;
            let owed = crate::properties::money(
                d["owed_cents"].as_i64().unwrap_or(0),
                d["currency"].as_str().unwrap_or("KES"),
            );
            Some((name.to_string(), owed))
        })
        .collect();
    let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let pick: Vec<&str> = match typed {
        Some(t) => crate::telegram_menu::closest(t, &names),
        None => names.iter().take(8).copied().collect(),
    };
    if pick.is_empty() {
        return (
            match typed {
                Some(_) => telegram_ux::paylink_usage(language),
                None => telegram_ux::nobody_owes(language),
            },
            None,
        );
    }
    let items: Vec<(String, String)> = rows
        .iter()
        .filter(|r| pick.contains(&r.0.as_str()))
        .map(|(n, owed)| (format!("{n} · {owed}"), format!("/paylink {n}")))
        .collect();
    let ask = match typed {
        Some(t) => telegram_ux::did_you_mean(language, t),
        None => telegram_ux::paylink_pick(language),
    };
    (ask, Some(crate::telegram_menu::keyboard(user_id, &items)))
}

/// Approve / Reject buttons for each void request this person may decide.
async fn decide_buttons<P, S>(
    orchestrator: &Orchestrator<P, S>,
    actor: &Actor,
    user_id: i64,
    language: &str,
) -> Option<teloxide::types::InlineKeyboardMarkup>
where
    P: LlmProvider,
    S: Store,
{
    // shortcut: team leaders decide only their team's requests and this list isn't filtered by team, so they type /approve N; add requested_by_id to PendingVoid to give them buttons.
    if !actor.role.can(guss_core::people::Action::DecideVoids)
        || actor.role == guss_core::people::Role::TeamLeader
    {
        return None;
    }
    let pending = orchestrator.pending_void_list().await.ok()?;
    let (yes, no) = telegram_ux::approve_reject(language);
    let rows: Vec<Vec<teloxide::types::InlineKeyboardButton>> = pending
        .iter()
        .take(10)
        .map(|p| {
            vec![
                teloxide::types::InlineKeyboardButton::callback(
                    format!("{yes} #{}", p.number),
                    crate::telegram_menu::offer(user_id, &format!("/approve {}", p.number)),
                ),
                teloxide::types::InlineKeyboardButton::callback(
                    format!("{no} #{}", p.number),
                    crate::telegram_menu::offer(user_id, &format!("/reject {}", p.number)),
                ),
            ]
        })
        .collect();
    (!rows.is_empty()).then(|| teloxide::types::InlineKeyboardMarkup::new(rows))
}

/// Friday's {"detail": "..."} reason, or the body as it came.
/// Some(reply) when voiding (or approving the void of) a large entry needs
/// the person to confirm it's them first (plan 16.4). Only with Friday,
/// and only when the void would really happen (`acts`).
async fn step_up_for_void<P: guss_llm::LlmProvider, S: guss_core::store::Store>(
    friday: Option<&FridayClient>,
    orchestrator: &crate::Orchestrator<P, S>,
    actor: &Actor,
    user_id: i64,
    number: i64,
    request: bool,
    acts: bool,
) -> Option<String> {
    let f = friday?;
    if !acts {
        return None;
    }
    let (line, worth) = orchestrator.void_target(number, request).await.ok()??;
    let home = orchestrator
        .business()
        .default_currency
        .trim()
        .to_uppercase();
    if !crate::step_up::needed(worth.as_ref(), &home) {
        return None;
    }
    let key = format!("{}:{number}", if request { "approve" } else { "void" });
    let what = format!("Void {line}");
    crate::step_up::gate(f, &actor.id, user_id, &key, &what).await
}

/// A scanned batch of parcels, each sent to Friday Fleets as the person
/// who scanned it: one line per parcel, saying what happened or why not.
async fn parcels(
    friday: &FridayClient,
    token: &str,
    action: &str,
    codes: &[(String, f64)],
) -> String {
    let done = match action {
        "out" => "out for delivery, with you",
        "delivered" => "delivered",
        "returned" => "returned",
        _ => "received here",
    };
    let mut lines = Vec::with_capacity(codes.len());
    for (code, _) in codes {
        let body = serde_json::json!({"code": code, "action": action});
        lines.push(
            match friday.post(token, "/api/fleets/parcels/scan", &body).await {
                Ok(_) => format!("{code}: {done}"),
                Err(crate::friday::FridayError::Forbidden(m)) if no_access(&m).is_some() => {
                    return no_access(&m).unwrap_or_default();
                }
                Err(
                    crate::friday::FridayError::Forbidden(m)
                    | crate::friday::FridayError::Status { body: m, .. },
                ) => {
                    format!("{code}: not done, {}", friday_reason(&m))
                }
                Err(e) => format!("{code}: not done, {e}"),
            },
        );
    }
    lines.join("\n")
}

/// A delivery command, run in Friday Fleets as the person who sent it
/// (their own Friday token: Fleets checks who may do what).
async fn delivery(
    friday: &FridayClient,
    actor: &Actor,
    cmd: crate::deliveries::Command,
    language: &str,
    business: &str,
) -> String {
    use crate::deliveries::{Command, name_key};
    let token = match friday.token_for_actor(&actor.id).await {
        Ok(Some(t)) => t,
        Ok(None) => return telegram_ux::link_first(language, business),
        Err(e) => {
            tracing::warn!(error = %e, "couldn't get a Friday token for a delivery");
            return "Friday didn't answer; try again.".into();
        }
    };
    let find = |code: &str| format!("/api/fleets/parcels?code={code}");
    match cmd {
        Command::Scan { code, action } => parcels(friday, &token, action, &[(code, 1.0)]).await,
        Command::Where { code } => match friday.get(&token, &find(&code)).await {
            Ok(v) => match v.as_array().and_then(|a| a.first()) {
                Some(p) => {
                    let status = match p["status"].as_str().unwrap_or("") {
                        "out_for_delivery" => "out for delivery",
                        "delivered" => "delivered",
                        "returned" => "returned",
                        _ => "received, not out yet",
                    };
                    let with = p["holder_email"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|h| format!(", with {h}"))
                        .unwrap_or_default();
                    let to = p["destination"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|d| format!(" (to {d})"))
                        .unwrap_or_default();
                    format!("{code}: {status}{with}{to}")
                }
                None => format!("No parcel {code} that you can see."),
            },
            Err(e) => delivery_error(&code, e),
        },
        Command::Assign { code, driver } => {
            let parcel = match friday.get(&token, &find(&code)).await {
                Ok(v) => v.as_array().and_then(|a| a.first()).cloned(),
                Err(e) => return delivery_error(&code, e),
            };
            let Some(parcel) = parcel else {
                return format!("No parcel {code} that you can see.");
            };
            let members = friday
                .get(&token, "/orgs/members")
                .await
                .unwrap_or_default();
            let want = name_key(&driver);
            let drivers: Vec<&serde_json::Value> = members
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|m| {
                            m["perms"]
                                .as_array()
                                .is_some_and(|p| p.iter().any(|x| x == "logistics"))
                        })
                        .filter(|m| {
                            let n = name_key(m["full_name"].as_str().unwrap_or(""));
                            !want.is_empty() && (n == want || n.starts_with(&want))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let [d] = drivers.as_slice() else {
                return if drivers.is_empty() {
                    format!(
                        "No driver called {driver}. Drivers are people with the logistics job in Friday, People."
                    )
                } else {
                    format!("More than one driver matches {driver}; use their full name.")
                };
            };
            let body = serde_json::json!({
                "user_id": d["user_id"], "email": d["email"], "name": d["full_name"],
            });
            let path = format!(
                "/api/fleets/parcels/{}/assign",
                parcel["id"].as_str().unwrap_or("")
            );
            match friday.post(&token, &path, &body).await {
                Ok(_) => format!(
                    "{code}: assigned to {}; they've been told.",
                    d["full_name"].as_str().unwrap_or(&driver)
                ),
                Err(e) => delivery_error(&code, e),
            }
        }
    }
}

/// Has Friday send the guest at `table` the M-Pesa prompt for the open bill
/// (the till's Paystack sale with Hospitality's bill_ref: paying closes the
/// table), then watches it for three minutes; not paid -> cancelled.
async fn table_prompt(
    f: Arc<FridayClient>,
    bot: Bot,
    chat_id: ChatId,
    token: String,
    table: String,
    phone: String,
    currency: String,
) -> String {
    use crate::deliveries::name_key;
    let title = format!("Table {}", table.to_uppercase());
    let orders = match f.get(&token, "/api/hospitality/orders").await {
        Ok(o) => o,
        Err(e) => return delivery_error(&title, e),
    };
    let want = name_key(&table);
    let open: Vec<&serde_json::Value> = orders
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| name_key(o["table_name"].as_str().unwrap_or("")) == want)
        .collect();
    let order = match open.as_slice() {
        [o] => *o,
        [] => return format!("No open bill for {title}."),
        _ => return format!("{title} has more than one open bill; take payment at the till."),
    };
    let bill = match f
        .get(
            &token,
            &format!(
                "/api/hospitality/orders/{}/bill",
                order["id"].as_str().unwrap_or("")
            ),
        )
        .await
    {
        Ok(b) => b,
        Err(e) => return delivery_error(&title, e),
    };
    let amount_cents = order["total_cents"].as_i64().unwrap_or(0);
    let body = serde_json::json!({
        "channel": "guss",
        "client_sale_id": format!("guss:table:{}", order["id"].as_str().unwrap_or("")),
        "currency": currency,
        "amount_cents": amount_cents,
        "lines": bill["lines"],
        "bill_ref": bill["bill_ref"],
        "phone": &phone,
    });
    let started = match f
        .post(&token, "/api/invoicing/pos/sales/pay-with-paystack", &body)
        .await
    {
        Ok(v) => v,
        Err(e) => return delivery_error(&title, e),
    };
    let invoice_id = started["invoice_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let amount = crate::properties::money(amount_cents, &currency);
    let reply = format!(
        "M-Pesa prompt for {amount} ({title}) sent to {phone}. Ask the guest to enter their M-Pesa PIN; I'll tell you when it's paid."
    );
    tokio::spawn(async move {
        let status_path = format!("/api/invoicing/pos/sales/{invoice_id}/status");
        for _ in 0..36 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            match f.get(&token, &status_path).await {
                Ok(v) if v["status"] == "paid" => {
                    let _ = send_text(&bot, chat_id, &format!("{title} paid by M-Pesa: {amount}."))
                        .await;
                    return;
                }
                Ok(v) if v["status"] == "void" => break,
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "couldn't check a table prompt"),
            }
        }
        let _ = f
            .post(
                &token,
                &format!("/api/invoicing/pos/sales/{invoice_id}/cancel"),
                &serde_json::json!({}),
            )
            .await;
        let _ = send_text(
            &bot,
            chat_id,
            &format!("No M-Pesa payment for {title}, so I cancelled the request (if they pay later, it's refunded). The bill is still open."),
        )
        .await;
    });
    reply
}

/// Has Friday send the tenant of `unit` the M-Pesa prompt for their oldest
/// rent bill, then watches the bill for five minutes and says when it's paid.
/// Not paid in time: the rent simply stays owed (nothing to cancel).
async fn rent_prompt(
    f: Arc<FridayClient>,
    bot: Bot,
    chat_id: ChatId,
    token: String,
    unit: String,
) -> String {
    use crate::deliveries::name_key;
    use crate::friday::FridayError;
    let fail = |e: FridayError| match e {
        FridayError::Status { status: 404, .. } => {
            "Update Friday (Friday Host, Update) to send rent prompts.".to_string()
        }
        e => delivery_error(&unit, e),
    };
    let units = match f.get(&token, "/api/properties/units").await {
        Ok(u) => u,
        Err(e) => return fail(e),
    };
    let want = name_key(&unit);
    let found: Vec<&serde_json::Value> = units
        .as_array()
        .into_iter()
        .flatten()
        .filter(|u| name_key(u["label"].as_str().unwrap_or("")) == want)
        .collect();
    let u = match found.as_slice() {
        [u] => *u,
        [] => return format!("No unit {unit} in Friday, Properties."),
        _ => {
            return format!(
                "More than one unit is called {unit}; send the prompt from Friday, Rent."
            );
        }
    };
    let lease = &u["lease"];
    if lease.is_null() {
        return format!("{unit} is empty: no tenant to ask.");
    }
    let tenant = lease["tenant_name"]
        .as_str()
        .unwrap_or("the tenant")
        .to_string();
    let bills = match f
        .get(&token, "/api/invoicing/invoices?source=properties")
        .await
    {
        Ok(b) => b,
        Err(e) => return fail(e),
    };
    let Some(bill) = crate::properties::oldest_owed(&lease["id"], &bills) else {
        return format!("{tenant} ({unit}) owes no rent.");
    };
    let id = bill["id"].as_str().unwrap_or_default().to_string();
    let sent = match f
        .post(
            &token,
            &format!("/api/invoicing/invoices/{id}/mpesa-prompt"),
            &serde_json::json!({}),
        )
        .await
    {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let amount = crate::properties::money(
        sent["amount_cents"].as_i64().unwrap_or(0),
        sent["currency"].as_str().unwrap_or("KES"),
    );
    let to = sent["sent_to"]
        .as_str()
        .unwrap_or("their phone")
        .to_string();
    let reply = format!(
        "M-Pesa prompt for {amount} sent to {tenant} ({unit}) on {to}. I'll tell you when it's paid."
    );
    tokio::spawn(async move {
        let path = format!("/api/invoicing/invoices/{id}");
        for _ in 0..30 {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            match f.get(&token, &path).await {
                Ok(v) if v["status"] == "paid" || v["balance_cents"].as_i64() == Some(0) => {
                    let _ = send_text(
                        &bot,
                        chat_id,
                        &format!("{unit} rent paid by M-Pesa: {amount} ({tenant})."),
                    )
                    .await;
                    return;
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "couldn't check a rent prompt"),
            }
        }
        let _ = send_text(
            &bot,
            chat_id,
            &format!("No M-Pesa payment from {tenant} ({unit}) yet; the rent is still owed."),
        )
        .await;
    });
    reply
}

/// A hospitality or properties question, answered from Friday as the person
/// asking. Empty when the business doesn't have that app (404): the model
/// answers as before.
async fn pack_reply(
    f: &FridayClient,
    token: &str,
    hosp: Option<crate::hospitality::Ask>,
    props: Option<crate::properties::Ask>,
) -> String {
    use crate::friday::FridayError;
    let fail = |app: &str, e: FridayError| match e {
        FridayError::Status { status: 404, .. } => String::new(),
        e => delivery_error(app, e),
    };
    if let Some(ask) = hosp {
        let menu = match f.get(token, "/api/hospitality/menu").await {
            Ok(m) => m,
            Err(e) => return fail("Hospitality", e),
        };
        // Without Inventory or open bills, portions are just unknown.
        let products = f
            .get(token, "/api/inventory/products")
            .await
            .unwrap_or_default();
        let orders = f
            .get(token, "/api/hospitality/orders")
            .await
            .unwrap_or_default();
        return crate::hospitality::reply(&ask, &menu, &products, &orders);
    }
    match props {
        Some(crate::properties::Ask::Empty) => match f.get(token, "/api/properties/units").await {
            Ok(units) => crate::properties::vacant(&units),
            Err(e) => fail("Properties", e),
        },
        Some(crate::properties::Ask::Unpaid) => {
            let got = async {
                Ok::<_, FridayError>((
                    f.get(token, "/api/properties/leases").await?,
                    f.get(token, "/api/properties/units").await?,
                    f.get(token, "/api/invoicing/invoices?source=properties")
                        .await?,
                ))
            };
            match got.await {
                Ok((leases, units, bills)) => {
                    crate::properties::unpaid(&leases, &units, &bills, chrono::Utc::now())
                }
                Err(e) => fail("Properties", e),
            }
        }
        None => String::new(),
    }
}

/// Friday refusing Guss for an app ("guss has no write access to
/// hospitality (...)"): which app and what Guss needs, in the owner's words.
/// It used to say "Fleets" for every app (seen 2026-12-24).
fn no_access(friday_says: &str) -> Option<String> {
    let rest = friday_says.split("guss has no ").nth(1)?;
    let mut words = rest.split_whitespace();
    let need = words.next()?; // read | write
    if words.next()? != "access" || words.next()? != "to" {
        return None;
    }
    let app: String = words
        .next()?
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    let mut name = app.clone();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    let what = if need == "write" {
        "change things in"
    } else {
        "read"
    };
    Some(format!(
        "Guss may not {what} {name} yet. The owner allows it in Friday: Apps & integrations, Guss, {name}: {need}."
    ))
}

fn delivery_error(code: &str, e: crate::friday::FridayError) -> String {
    match e {
        crate::friday::FridayError::Forbidden(ref m) if no_access(m).is_some() => {
            no_access(m).unwrap_or_default()
        }
        crate::friday::FridayError::Forbidden(m)
        | crate::friday::FridayError::Status { body: m, .. } => {
            format!("{code}: not done, {}", friday_reason(&m))
        }
        e => format!("{code}: not done, {e}"),
    }
}

fn friday_reason(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["detail"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.chars().take(200).collect())
}

static MANAGER_MENUS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<i64>>> =
    std::sync::LazyLock::new(Default::default);

/// A scanned batch (crate::scan): Sell and Stock in record it; Check shows
/// the product, as the person may see it in Friday, remembered so "sold 2"
/// means that product.
async fn scanned<P: guss_llm::LlmProvider, S: guss_core::store::Store>(
    friday: Option<&FridayClient>,
    orchestrator: &crate::Orchestrator<P, S>,
    actor: &Actor,
    conversation_key: &str,
    data: &str,
    language: &str,
) -> String {
    use crate::scan::{self, Mode};
    let (mode, codes) = scan::parse(data);
    let Some((code, _)) = codes.first() else {
        return "Nothing was scanned.".into();
    };
    let code = code.as_str();
    let business = orchestrator.business();
    let Some(f) = friday else {
        return format!("Scanned: {code}");
    };
    let token = match f.token_for_actor(&actor.id).await {
        Ok(Some(t)) => t,
        Ok(None) => return telegram_ux::link_first(language, &business.name),
        Err(e) => {
            tracing::warn!(error = %e, "couldn't get a Friday token for a scan");
            return format!("Scanned: {code} (Friday didn't answer; try again)");
        }
    };
    if let Mode::Parcel(action) = mode {
        return parcels(f, &token, action, &codes).await;
    }
    let products = match f.get(&token, "/api/inventory/products").await {
        Ok(p) => p,
        // No Inventory access for this person or for Guss: say so plainly.
        Err(crate::friday::FridayError::Forbidden(_)) => {
            return format!("Scanned: {code}. You or Guss can't read Inventory in Friday.");
        }
        Err(e) => {
            tracing::warn!(error = %e, "couldn't look up scanned codes");
            return format!("Scanned: {code} (Friday didn't answer; try again)");
        }
    };
    if mode == Mode::Sell {
        // Ask how the customer pays: cash, or an M-Pesa prompt to their phone.
        let (events, problems) = scan::events(mode, &products, &codes, business);
        if events.is_empty() {
            return problems.join("\n");
        }
        let lines = scan::sale_lines(&products, &codes);
        let amount_cents: i64 = events
            .iter()
            .map(|e| match e {
                guss_core::domain::BusinessEvent::Sale(s) => s.total().amount.minor_units,
                _ => 0,
            })
            .sum();
        let currency = business.default_currency.trim().to_uppercase();
        let total =
            guss_core::money::CurrencyAmount::new(amount_cents as f64 / 100.0, currency.as_str());
        let mut reply: Vec<String> = lines
            .iter()
            .map(|l| {
                format!(
                    "{} x{}",
                    l["description"].as_str().unwrap_or("?"),
                    l["quantity"]
                )
            })
            .collect();
        reply.extend(problems);
        reply.push(crate::basket::say::question(&total.to_string(), language));
        crate::basket::hold(
            conversation_key,
            crate::basket::Basket {
                events,
                lines,
                amount_cents,
                currency,
            },
        );
        return reply.join("\n");
    }
    if mode != Mode::Check {
        // Stock in: record the batch, with the usual confirmation and undo.
        let (events, problems) = scan::events(mode, &products, &codes, business);
        let mut reply = problems.join("\n");
        if !events.is_empty() {
            let saved = orchestrator
                .record(actor, conversation_key, events)
                .await
                .unwrap_or_else(|e| e.user_message(language));
            reply = if reply.is_empty() {
                saved
            } else {
                format!("{saved}\n{reply}")
            };
        }
        return reply;
    }
    match scan::matching(&products, code) {
        Some(p) => {
            let name = p
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(code)
                .to_string();
            orchestrator.note_scanned(conversation_key, &name).await;
            crate::basket::checked(conversation_key, code);
            format!(
                "{}\n{}",
                scan::product_line(p, &business.default_currency),
                crate::journal_texts::pick(
                    language,
                    "Tap Sell 1 or Got more below, or say \"sold 2\".",
                    "Ketuk Jual 1 atau Stok masuk di bawah, atau bilang \"terjual 2\".",
                    "Gusa Uza 1 au Mzigo umeingia hapa chini, au sema \"nimeuza 2\".",
                )
            )
        }
        None => format!(
            "No product in Friday has the code {code}. Add it in Inventory (barcode field), or tell me what it is."
        ),
    }
}

fn with_paid_by(
    events: Vec<guss_core::domain::BusinessEvent>,
    how: &str,
) -> Vec<guss_core::domain::BusinessEvent> {
    events
        .into_iter()
        .map(|e| match e {
            guss_core::domain::BusinessEvent::Sale(mut s) => {
                s.paid_by = Some(how.to_string());
                guss_core::domain::BusinessEvent::Sale(s)
            }
            other => other,
        })
        .collect()
}

/// Has Friday send the customer the M-Pesa prompt for the basket, then
/// watches the sale for three minutes: paid -> recorded in Guss (already in
/// Friday) and said in the chat; not paid -> cancelled in Friday (a late
/// payment is refunded) and the basket waits for cash or another number.
#[allow(clippy::too_many_arguments)]
async fn mpesa_prompt<P, S>(
    orchestrator: Arc<Orchestrator<P, S>>,
    friday: Arc<FridayClient>,
    bot: Bot,
    chat_id: ChatId,
    actor: Actor,
    conversation_key: String,
    basket: crate::basket::Basket,
    phone: String,
    language: String,
) -> String
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    use crate::basket::say;
    let token = match friday.token_for_actor(&actor.id).await {
        Ok(Some(t)) => t,
        Ok(None) => return telegram_ux::link_first(&language, &orchestrator.business().name),
        Err(e) => return format!("Friday didn't answer ({e}); try again."),
    };
    let first = basket.events.first().map(|e| e.id()).unwrap_or_default();
    let body = serde_json::json!({
        "channel": "guss",
        "client_sale_id": format!("guss:{first}"),
        "currency": basket.currency,
        "amount_cents": basket.amount_cents,
        "lines": basket.lines,
        "phone": &phone,
    });
    let started = match friday
        .post(&token, "/api/invoicing/pos/sales/pay-with-paystack", &body)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            // Wrong number, no Paystack, no cashier job: say Friday's reason; keep the basket.
            crate::basket::hold(&conversation_key, basket);
            return format!("{e}");
        }
    };
    let invoice_id = started["invoice_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let total = guss_core::money::CurrencyAmount::new(
        basket.amount_cents as f64 / 100.0,
        basket.currency.as_str(),
    );
    let reply = match started["prompt"].as_str() {
        // The same sale asked twice: Friday says it's still waiting.
        Some(p) if p.starts_with("Already sent") => p.to_string(),
        _ => say::sent(&phone, &total.to_string(), &language),
    };
    tokio::spawn(async move {
        let status_path = format!("/api/invoicing/pos/sales/{invoice_id}/status");
        for _ in 0..36 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let status = match friday.get(&token, &status_path).await {
                Ok(v) => v["status"].as_str().unwrap_or_default().to_string(),
                Err(e) => {
                    tracing::warn!(error = %e, "couldn't check an M-Pesa prompt");
                    continue;
                }
            };
            if status == "paid" {
                let events = with_paid_by(basket.events, crate::friday_sync::PAID_THROUGH_FRIDAY);
                let saved = orchestrator
                    .record_paid(&actor, &conversation_key, events)
                    .await
                    .unwrap_or_else(|e| e.user_message(&language));
                let _ = send_guided(
                    &bot,
                    chat_id,
                    &format!("{}\n{saved}", say::paid(&total.to_string(), &language)),
                    scan_markup(chat_id.0, &language),
                )
                .await;
                return;
            }
            if status == "void" {
                break;
            }
        }
        let _ = friday
            .post(
                &token,
                &format!("/api/invoicing/pos/sales/{invoice_id}/cancel"),
                &serde_json::json!({}),
            )
            .await;
        crate::basket::hold(&conversation_key, basket);
        let _ = send_guided(
            &bot,
            chat_id,
            say::not_paid(&language),
            Some(telegram_ux::pay_keyboard(&language).into()),
        )
        .await;
    });
    reply
}

async fn handle_message<P, S>(
    orchestrator: &Arc<Orchestrator<P, S>>,
    voice: &VoiceSupport,
    bot: &Bot,
    access: &TelegramAccess,
    friday_arc: Option<Arc<FridayClient>>,
    msg: teloxide::types::Message,
) -> Result<(), TelegramError>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    let friday = friday_arc.as_deref();
    let chat_id = msg.chat.id;
    let conversation_key = chat_id.0.to_string();
    let provider_message_id = msg.id.0.to_string();
    let language = orchestrator.business().language.clone();
    let business_name = orchestrator.business().name.clone();

    // Groups would let anyone in them write to the books.
    if !msg.chat.is_private() {
        send_text(bot, chat_id, &telegram_ux::private_chats_only(&language)).await?;
        return Ok(());
    }
    let Some(user) = msg.from.as_ref() else {
        return Ok(());
    };
    let user_id = user.id.0 as i64;
    let command = msg.text().and_then(telegram_ux::parse_command);

    if command == Some(Command::MyId) {
        send_text(bot, chat_id, &telegram_ux::your_id(&language, user_id)).await?;
        return Ok(());
    }
    // The one-tap link from Friday ("Link my Telegram"): before the role
    // check, since this is what gives them one.
    if let Some(Command::StartLink(code)) = &command {
        let reply = match friday {
            None => telegram_ux::link_unavailable(&language),
            Some(f) => match f.redeem(code, user_id, &user.first_name).await {
                Ok(redeemed) => {
                    linked_reply(
                        f,
                        user,
                        chat_id.0,
                        &language,
                        &business_name,
                        &redeemed.guss_role,
                    )
                    .await
                }
                Err(crate::friday::FridayError::Status { body, .. }) => {
                    telegram_ux::linked_failed(&language, &friday_reason(&body))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "couldn't redeem a link from Friday");
                    telegram_ux::linked_failed(&language, "Friday didn't answer; try again")
                }
            },
        };
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }
    if command == Some(Command::Link) {
        let reply = match friday {
            None => telegram_ux::link_unavailable(&language),
            Some(f) => match f.link_code(user_id, &user.first_name).await {
                Ok(code) => {
                    tracing::info!(user_id, "link code sent");
                    f.refresh().await;
                    telegram_ux::link_code(&language, &code)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "couldn't get a Friday link code");
                    telegram_ux::link_failed(&language)
                }
            },
        };
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }
    let Some(role) = role_of(access, friday, user_id).await else {
        if let Some(f) = friday {
            let reply = if linked_without_role(f, user_id).await {
                telegram_ux::role_cant_use_guss(&language)
            } else {
                telegram_ux::link_first(&language, &business_name)
            };
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        tracing::info!(user_id, "refused a message from a user who isn't allowed");
        send_text(
            bot,
            chat_id,
            &telegram_ux::private_bot(&language, &business_name, user_id),
        )
        .await?;
        return Ok(());
    };
    let name = match &user.last_name {
        Some(last) => format!("{} {last}", user.first_name),
        None => user.first_name.clone(),
    };
    let mut actor = Actor::new(format!("telegram:{user_id}"), name, role);
    if role == Role::TeamLeader
        && let Some(f) = friday
        && let Ok(people) = f.people().await
    {
        actor = actor.with_team(people.team_of(user_id));
    }
    // The message-box buttons follow the business's packs (every plain reply carries them).
    refresh_packs(friday, &actor, chat_id.0, &language).await;
    // Owners', managers' and team leaders' own chats get their fuller menu, once per run.
    if role >= Role::TeamLeader
        && MANAGER_MENUS
            .lock()
            .map(|mut m| m.insert(user_id))
            .unwrap_or(false)
    {
        telegram_ux::apply_manager_menu(bot, chat_id, &language, role).await;
    }
    let api = |e: crate::OrchestratorError| TelegramError::Api(e.to_string());

    // The deliveries pack (docs/SKILL-PACKS.md): "delivered WB-1042",
    // "where is WB-12", "assign WB-12 to Otieno", read without the model.
    if let (Some(f), Some(cmd)) = (friday, msg.text().and_then(crate::deliveries::parse)) {
        let reply = delivery(f, &actor, cmd, &language, &business_name).await;
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }

    // The restock pack: "what should I buy?" from Friday Inventory's list.
    if let (Some(f), Some(true)) = (friday, msg.text().map(crate::restock::is_restock_question)) {
        let reply = match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => match f.get(&token, "/api/inventory/restock").await {
                Ok(rows) => crate::restock::reply(&rows),
                // An Inventory from before the restock list: the model answers as before.
                Err(crate::friday::FridayError::Status { status: 404, .. }) => String::new(),
                Err(e) => delivery_error("Restock", e),
            },
            Ok(None) => telegram_ux::link_first(&language, &business_name),
            Err(_) => "Friday didn't answer; try again.".into(),
        };
        if !reply.is_empty() {
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
    }

    // The hospitality and properties packs: read-only questions, no model.
    // "how are we doing", "report month": the report without the model.
    if let Some(window) = msg.text().and_then(crate::owner_report::asked) {
        let reply = orchestrator
            .handle_report_for(&actor, window)
            .await
            .map_err(api)?;
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }

    // Pack writes ("pilau finished", "log a leak in B3", "B3 paid 25000"): ask first.
    if let (Some(f), Some(w)) = (friday, msg.text().and_then(crate::pack_writes::parse)) {
        let asked = match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => prepare_write(f, &token, w, &actor).await,
            Ok(None) => Err(telegram_ux::link_first(&language, &business_name)),
            Err(_) => Err("Friday didn't answer; try again.".into()),
        };
        match asked {
            Ok((question, action)) => {
                let (yes, no) = telegram_ux::yes_no(&language);
                let buttons = crate::telegram_menu::confirm(user_id, action, yes, no);
                send_guided(bot, chat_id, &question, Some(buttons.into())).await?;
                return Ok(());
            }
            // An app the business doesn't have: the model answers as before.
            Err(reply) if reply.is_empty() => {}
            Err(reply) => {
                send_text(bot, chat_id, &reply).await?;
                return Ok(());
            }
        }
    }

    // "send rent prompt to B3": the tenant's M-Pesa prompt for their oldest rent bill.
    if let (Some(f), Some(unit)) = (
        friday_arc.clone(),
        msg.text().and_then(crate::properties::prompt_unit),
    ) {
        let reply = match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => rent_prompt(f, bot.clone(), chat_id, token, unit).await,
            Ok(None) => telegram_ux::link_first(&language, &business_name),
            Err(_) => "Friday didn't answer; try again.".into(),
        };
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }

    // "mpesa prompt table 4 0712 345 678": the table's bill to the guest's phone.
    if let (Some(f), Some((table, phone))) = (
        friday_arc.clone(),
        msg.text().and_then(crate::hospitality::prompt_table),
    ) {
        let currency = orchestrator
            .business()
            .default_currency
            .trim()
            .to_uppercase();
        let reply = match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => {
                table_prompt(f, bot.clone(), chat_id, token, table, phone, currency).await
            }
            Ok(None) => telegram_ux::link_first(&language, &business_name),
            Err(_) => "Friday didn't answer; try again.".into(),
        };
        send_text(bot, chat_id, &reply).await?;
        return Ok(());
    }

    let hosp = msg.text().and_then(crate::hospitality::parse);
    let props = msg.text().and_then(crate::properties::parse);
    if let Some(f) = friday
        && (hosp.is_some() || props.is_some())
    {
        let reply = match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => pack_reply(f, &token, hosp, props).await,
            Ok(None) => telegram_ux::link_first(&language, &business_name),
            Err(_) => "Friday didn't answer; try again.".into(),
        };
        if !reply.is_empty() {
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
    }

    // A code from the scan page (plan 16.3).
    if let Some(data) = msg.web_app_data() {
        let reply = scanned(
            friday,
            orchestrator,
            &actor,
            &conversation_key,
            &data.data,
            &language,
        )
        .await;
        send_guided(
            bot,
            chat_id,
            &reply,
            next_step(&conversation_key, &language),
        )
        .await?;
        return Ok(());
    }

    // A checked product's buttons: Sell 1, Got more (then how many), Done.
    if let (Some((code, asking)), Some(text)) =
        (crate::basket::last_checked(&conversation_key), msg.text())
    {
        use crate::basket::{CheckTap, check_tap};
        let qty = text
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|n| *n > 0.0);
        let batch = match (check_tap(text), asking, qty) {
            (Some(CheckTap::SellOne), _, _) => {
                Some(serde_json::json!({"m": "sell", "c": [[code, 1]]}))
            }
            (_, true, Some(n)) => Some(serde_json::json!({"m": "stock", "c": [[code, n]]})),
            (Some(CheckTap::GotMore), _, _) => {
                crate::basket::ask_quantity(&conversation_key);
                send_guided(
                    bot,
                    chat_id,
                    crate::basket::say::how_many(&language),
                    Some(teloxide::types::ForceReply::new().into()),
                )
                .await?;
                return Ok(());
            }
            (Some(CheckTap::Done), _, _) => {
                crate::basket::forget_checked(&conversation_key);
                send_guided(
                    bot,
                    chat_id,
                    crate::basket::say::ready(&language),
                    scan_markup(chat_id.0, &language),
                )
                .await?;
                return Ok(());
            }
            // Anything else is an ordinary message ("sold 2" still works).
            _ => None,
        };
        if let Some(batch) = batch {
            crate::basket::forget_checked(&conversation_key);
            let reply = scanned(
                friday,
                orchestrator,
                &actor,
                &conversation_key,
                &batch.to_string(),
                &language,
            )
            .await;
            send_guided(
                bot,
                chat_id,
                &reply,
                next_step(&conversation_key, &language),
            )
            .await?;
            return Ok(());
        }
    }

    // The answer to "cash or M-Pesa number?" after a scanned Sell basket.
    if crate::basket::waiting(&conversation_key)
        && let Some(text) = msg.text()
    {
        use crate::basket::{Answer, say};
        let answer = crate::basket::answer(text);
        let basket = crate::basket::take(&conversation_key);
        match (answer, basket) {
            // Something that looks like neither: keep the basket and say what to do.
            (Answer::Other, Some(b)) if text.chars().any(|c| c.is_ascii_digit()) => {
                crate::basket::hold(&conversation_key, b);
                send_guided(
                    bot,
                    chat_id,
                    say::not_a_phone(&language),
                    Some(telegram_ux::pay_keyboard(&language).into()),
                )
                .await?;
                return Ok(());
            }
            (Answer::Other, _) | (_, None) => {
                send_guided(
                    bot,
                    chat_id,
                    say::lapsed(&language),
                    scan_markup(chat_id.0, &language),
                )
                .await?;
            }
            (Answer::Cancel, Some(_)) => {
                send_guided(
                    bot,
                    chat_id,
                    say::dropped(&language),
                    scan_markup(chat_id.0, &language),
                )
                .await?;
                return Ok(());
            }
            (Answer::AskPhone, Some(b)) => {
                crate::basket::hold(&conversation_key, b);
                send_guided(
                    bot,
                    chat_id,
                    say::ask_phone(&language),
                    Some(teloxide::types::ForceReply::new().into()),
                )
                .await?;
                return Ok(());
            }
            (Answer::Cash, Some(b)) => {
                let events = with_paid_by(b.events, "cash");
                let reply = orchestrator
                    .record(&actor, &conversation_key, events)
                    .await
                    .unwrap_or_else(|e| e.user_message(&language));
                send_guided(bot, chat_id, &reply, scan_markup(chat_id.0, &language)).await?;
                return Ok(());
            }
            (Answer::Phone(phone), Some(b)) => {
                let reply = match friday_arc.clone() {
                    Some(f) => {
                        mpesa_prompt(
                            orchestrator.clone(),
                            f,
                            bot.clone(),
                            chat_id,
                            actor.clone(),
                            conversation_key.clone(),
                            b,
                            phone,
                            language.clone(),
                        )
                        .await
                    }
                    None => telegram_ux::link_unavailable(&language).to_string(),
                };
                send_text(bot, chat_id, &reply).await?;
                return Ok(());
            }
        }
    }

    match command {
        // One business per Guss of its own; switching is the shared bot's.
        Some(Command::Switch(_)) => {
            send_text(
                bot,
                chat_id,
                &telegram_ux::switch_one(&language, &business_name),
            )
            .await?;
            return Ok(());
        }
        Some(Command::Start) => {
            let reply = telegram_ux::welcome(&language, &business_name, &user.first_name);
            send_guided(bot, chat_id, &reply, scan_markup(chat_id.0, &language)).await?;
            return Ok(());
        }
        Some(Command::Help) => {
            send_guided(
                bot,
                chat_id,
                &telegram_ux::help(&language),
                scan_markup(chat_id.0, &language),
            )
            .await?;
            return Ok(());
        }
        Some(Command::Report(arg)) => {
            let reply = match telegram_ux::report_window(arg.as_deref()) {
                Some(window) => orchestrator
                    .handle_report_for(&actor, window)
                    .await
                    .map_err(api)?,
                None => telegram_ux::bad_report_window(&language),
            };
            let periods = telegram_ux::report_periods(&language)
                .into_iter()
                .map(|(label, word)| (label.to_string(), format!("/report {word}")))
                .collect::<Vec<_>>();
            let buttons = crate::telegram_menu::keyboard(user_id, &periods);
            send_guided(bot, chat_id, &reply, Some(buttons.into())).await?;
            return Ok(());
        }
        Some(Command::History) => {
            let reply = orchestrator.history(&actor, 15).await.map_err(api)?;
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        Some(Command::Scan) => {
            let url = std::env::var("GUSS_CHANNEL__TELEGRAM_SCAN_URL").unwrap_or_default();
            match telegram_ux::main_keyboard(url.trim(), &language, packs_of(chat_id.0))
                .filter(|_| !url.trim().is_empty())
            {
                Some(keyboard) => {
                    bot.send_message(chat_id, telegram_ux::scan_prompt(&language))
                        .reply_markup(keyboard)
                        .await
                        .map_err(|e| TelegramError::Api(e.to_string()))?;
                }
                None => send_text(bot, chat_id, telegram_ux::scan_not_set_up(&language)).await?,
            }
            return Ok(());
        }
        Some(Command::Pending) => {
            let reply = orchestrator.pending_voids(&actor).await.map_err(api)?;
            let buttons = decide_buttons(orchestrator, &actor, user_id, &language).await;
            send_guided(bot, chat_id, &reply, buttons.map(Into::into)).await?;
            return Ok(());
        }
        Some(Command::Void(arg)) => {
            let Some((number, reason)) = telegram_ux::number_and_rest(arg.as_deref()) else {
                send_text(bot, chat_id, &telegram_ux::void_usage(&language)).await?;
                return Ok(());
            };
            if let Some(stop) = step_up_for_void(
                friday,
                orchestrator,
                &actor,
                user_id,
                number,
                false,
                actor.role.can(guss_core::people::Action::VoidDirectly),
            )
            .await
            {
                send_text(bot, chat_id, &stop).await?;
                return Ok(());
            }
            let outcome = orchestrator
                .void_entry(&actor, number, &reason)
                .await
                .map_err(api)?;
            deliver(bot, access, friday, chat_id, outcome).await?;
            return Ok(());
        }
        Some(Command::Approve(ref arg)) | Some(Command::Reject(ref arg)) => {
            let approve = matches!(command, Some(Command::Approve(_)));
            let Some((number, _)) = telegram_ux::number_and_rest(arg.as_deref()) else {
                let buttons = decide_buttons(orchestrator, &actor, user_id, &language).await;
                let reply = match &buttons {
                    Some(_) => orchestrator.pending_voids(&actor).await.map_err(api)?,
                    None => telegram_ux::decide_usage(&language),
                };
                send_guided(bot, chat_id, &reply, buttons.map(Into::into)).await?;
                return Ok(());
            };
            if let Some(stop) = step_up_for_void(
                friday,
                orchestrator,
                &actor,
                user_id,
                number,
                true,
                approve && actor.role.can(guss_core::people::Action::DecideVoids),
            )
            .await
            {
                send_text(bot, chat_id, &stop).await?;
                return Ok(());
            }
            let outcome = orchestrator
                .decide_void(&actor, number, approve)
                .await
                .map_err(api)?;
            deliver(bot, access, friday, chat_id, outcome).await?;
            return Ok(());
        }
        Some(Command::PayLink(arg)) => {
            let (reply, buttons) = match (arg.as_deref(), friday) {
                (_, None) => (telegram_ux::link_unavailable(&language), None),
                (None, Some(f)) => who_owes(f, user_id, None, &language).await,
                (Some(customer), Some(f)) => {
                    match pay_link(orchestrator, f, &actor, user_id, customer, &language).await {
                        Ok(reply) => (reply, None),
                        // Not a customer who owes: the closest names, as buttons.
                        Err(not_found) => {
                            let (hint, buttons) =
                                who_owes(f, user_id, Some(customer), &language).await;
                            (if buttons.is_some() { hint } else { not_found }, buttons)
                        }
                    }
                }
            };
            send_guided(bot, chat_id, &reply, buttons.map(Into::into)).await?;
            return Ok(());
        }
        Some(Command::Print(arg)) => {
            let reply = match (arg.as_deref(), friday) {
                (None, _) => telegram_ux::print_usage(&language),
                (Some(_), None) => telegram_ux::link_unavailable(&language),
                (Some(a), Some(f)) => {
                    till_job(
                        orchestrator,
                        f,
                        user_id,
                        telegram_ux::print_job(a),
                        &language,
                    )
                    .await
                }
            };
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        Some(Command::Drawer) => {
            let reply = match friday {
                None => telegram_ux::link_unavailable(&language),
                Some(f) => {
                    let job = serde_json::json!({"kind": "open_drawer"});
                    till_job(orchestrator, f, user_id, job, &language).await
                }
            };
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        Some(Command::Retry(arg)) => {
            let reply = match telegram_ux::number_and_rest(arg.as_deref()) {
                None => telegram_ux::retry_usage(&language),
                Some((number, _)) => orchestrator.resend(&actor, number).await.map_err(api)?,
            };
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        Some(Command::Confirm(ref key)) | Some(Command::Cancel(ref key)) => {
            let yes = matches!(command, Some(Command::Confirm(_)));
            let action = key
                .as_deref()
                .and_then(|k| crate::telegram_menu::claim(user_id, k));
            let reply = match (action, friday, yes) {
                (None, _, _) => telegram_ux::button_expired(&language),
                (Some(_), _, false) => telegram_ux::dropped_write(&language),
                (Some(_), None, true) => telegram_ux::link_unavailable(&language),
                (Some(a), Some(f), true) => match f.token_for(user_id).await {
                    Ok(Some(token)) => do_write(f, &token, &a).await,
                    _ => telegram_ux::link_first(&language, &business_name),
                },
            };
            send_text(bot, chat_id, &reply).await?;
            return Ok(());
        }
        Some(Command::Unknown) => {
            send_text(bot, chat_id, &telegram_ux::unknown_command(&language)).await?;
            return Ok(());
        }
        Some(Command::Undo)
        | Some(Command::MyId)
        | Some(Command::Link)
        | Some(Command::StartLink(_))
        | None => {}
    }
    let undo_text = (command == Some(Command::Undo)).then(|| "undo".to_string());

    let text = if let Some(undo) = undo_text {
        undo
    } else if let Some(text) = msg.text() {
        text.to_string()
    } else if let Some(telegram_voice) = msg.voice() {
        match transcribe_voice_note(voice, bot, telegram_voice.file.id.clone()).await {
            Ok(transcript) => transcript,
            Err(e) => {
                send_text(
                    bot,
                    chat_id,
                    &format!("Couldn't understand that voice note: {e}"),
                )
                .await?;
                return Ok(());
            }
        }
    } else if let Some(sizes) = msg.photo() {
        // A receipt: it goes with the pay-me-back expense in its caption,
        // or in the next message.
        match download_photo(bot, sizes).await {
            Ok(jpeg) => crate::receipts::hold(&conversation_key, jpeg),
            Err(e) => {
                tracing::warn!(error = %e, "couldn't download a receipt photo");
                send_text(bot, chat_id, "Couldn't get that photo; send it again.").await?;
                return Ok(());
            }
        }
        match msg.caption().map(str::trim).filter(|c| !c.is_empty()) {
            Some(caption) => caption.to_string(),
            None => {
                send_text(
                    bot,
                    chat_id,
                    crate::journal_texts::receipt_waiting(&language),
                )
                .await?;
                return Ok(());
            }
        }
    } else {
        send_text(
            bot,
            chat_id,
            "I can only read text, voice notes or receipt photos right now.",
        )
        .await?;
        return Ok(());
    };

    let reply = match orchestrator
        .handle_inbound_as(
            &actor,
            &conversation_key,
            SourceChannel::Telegram,
            &provider_message_id,
            &text,
        )
        .await
    {
        Ok(reply) => reply,
        // Say so instead of going quiet: the person must know nothing was
        // recorded.
        Err(e) => {
            tracing::warn!(error = %e, "couldn't handle a Telegram message");
            Some(e.user_message(&language))
        }
    };

    let Some(reply_text) = reply else {
        return Ok(()); // redelivered update, already handled
    };
    crate::receipts::attach(
        &conversation_key,
        &orchestrator.just_saved_pay_back(&conversation_key).await,
    );

    // "Which soda?": the products as buttons; a tap answers as if typed.
    match orchestrator.product_choices(&conversation_key).await {
        Some(choices) => {
            let markup = crate::telegram_menu::keyboard(user_id, &choices);
            send_guided(bot, chat_id, &reply_text, Some(markup.into())).await?;
        }
        None => send_text(bot, chat_id, &reply_text).await?,
    }

    if let Some(tts) = &voice.tts {
        match tts.synthesize(&reply_text).await {
            Ok(clip) => {
                let file_name = match clip.format {
                    AudioFormat::Wav => "reply.wav",
                    AudioFormat::Mp3 => "reply.mp3",
                };
                // Sent via send_audio rather than send_voice: Telegram's
                // "voice message" bubble requires OGG/Opus specifically,
                // which Guss's TTS backends don't produce - this plays as
                // a normal audio attachment instead.
                if let Err(e) = bot
                    .send_audio(chat_id, InputFile::memory(clip.bytes).file_name(file_name))
                    .await
                {
                    tracing::warn!(error = %e, "failed to send TTS audio to Telegram");
                }
            }
            Err(e) => tracing::warn!(error = %e, "TTS synthesis failed for Telegram reply"),
        }
    }

    Ok(())
}

/// The largest size of a photo Telegram offers under 1 MB (Friday's limit), as JPEG bytes.
async fn download_photo(
    bot: &Bot,
    sizes: &[teloxide::types::PhotoSize],
) -> Result<Vec<u8>, TelegramError> {
    let best = sizes
        .iter()
        .filter(|p| p.file.size <= 1024 * 1024)
        .max_by_key(|p| p.width * p.height)
        .ok_or_else(|| TelegramError::Api("the photo is too large".into()))?;
    let file = bot
        .get_file(best.file.id.clone())
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?;
    let url = format!(
        "https://api.telegram.org/file/bot{}/{}",
        bot.token(),
        file.path
    );
    let bytes = reqwest::get(&url)
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| TelegramError::Api(e.without_url().to_string()))?
        .bytes()
        .await
        .map_err(|e| TelegramError::Api(e.without_url().to_string()))?;
    Ok(bytes.to_vec())
}

async fn transcribe_voice_note(
    voice: &VoiceSupport,
    bot: &Bot,
    file_id: teloxide::types::FileId,
) -> Result<String, TelegramError> {
    let Some(stt) = &voice.stt else {
        return Err(TelegramError::Api(
            "no speech-to-text provider is configured".to_string(),
        ));
    };

    let file = bot
        .get_file(file_id)
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?;
    let url = format!(
        "https://api.telegram.org/file/bot{}/{}",
        bot.token(),
        file.path
    );
    let bytes = reqwest::get(&url)
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?
        .bytes()
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?;

    let wav = guss_voice::convert::to_wav16k_mono(&bytes)
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?;
    stt.transcribe(&wav)
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))
}

/// Who this Telegram user is. With Friday connected, Friday decides: a
/// linked person has their Friday role (a viewer can't use Guss), and an
/// unlinked one must /link first. The owner set in Guss's own settings
/// always gets in, and if Friday can't be reached the configured ids
/// apply, so nobody is locked out by an outage.
async fn role_of(
    access: &TelegramAccess,
    friday: Option<&FridayClient>,
    user_id: i64,
) -> Option<Role> {
    let Some(friday) = friday else {
        return access.role_of(user_id);
    };
    if access.owner_chat_id == Some(user_id) {
        return Some(Role::Owner);
    }
    match friday.people().await {
        Ok(people) if people.by_telegram.contains_key(&user_id) => {
            people.by_telegram.get(&user_id).and_then(|p| p.role)
        }
        // Not in the cached list: they may have just entered their code
        // in Friday, so ask again rather than say "link first" for a minute.
        Ok(_) => {
            if !friday
                .refresh_unless_recent(std::time::Duration::from_secs(10))
                .await
            {
                return None;
            }
            friday
                .people()
                .await
                .ok()
                .and_then(|p| p.by_telegram.get(&user_id).and_then(|p| p.role))
        }
        Err(e) => {
            tracing::warn!(error = %e, "Friday unreachable; using the configured Telegram ids");
            access.role_of(user_id)
        }
    }
}

/// Linked in Friday, but with a role that can't use Guss (a viewer).
async fn linked_without_role(friday: &FridayClient, user_id: i64) -> bool {
    friday.people().await.is_ok_and(|p| {
        p.by_telegram
            .get(&user_id)
            .is_some_and(|p| p.role.is_none())
    })
}

/// Who hears about a void request from `from`: the owner and managers
/// typed into Guss's settings, every owner and manager linked through
/// Friday (plan 16.1: linked owners never got them), and `from`'s team
/// leader.
async fn approvers(access: &TelegramAccess, friday: Option<&FridayClient>, from: &str) -> Vec<i64> {
    let mut ids = access.approver_chats();
    if let Some(f) = friday
        && let Ok(people) = f.people().await
    {
        if let Some(lead) = people.team_leader_of(from)
            && !ids.contains(&lead)
        {
            ids.push(lead);
        }
        for p in people.by_telegram.values() {
            if matches!(p.role, Some(Role::Owner | Role::Manager)) && !ids.contains(&p.telegram_id)
            {
                ids.push(p.telegram_id);
            }
        }
    }
    ids
}

/// Sends the reply, then the notices for other people: void requests to
/// the owner and managers (not back to the person asking), decisions to
/// the person who asked. A notice that can't be delivered is logged, never
/// fatal: the request is stored and visible in /pending either way.
async fn deliver(
    bot: &Bot,
    access: &TelegramAccess,
    friday: Option<&FridayClient>,
    chat_id: ChatId,
    outcome: Outcome,
) -> Result<(), TelegramError> {
    send_text(bot, chat_id, &outcome.reply).await?;
    for notice in outcome.notify {
        let (targets, text) = match notice {
            Notify::Approvers { from, text } => (approvers(access, friday, &from).await, text),
            Notify::Person(id, text) => {
                match id.strip_prefix("telegram:").and_then(|n| n.parse().ok()) {
                    Some(n) => (vec![n], text),
                    None => continue,
                }
            }
        };
        for target in targets.into_iter().filter(|t| *t != chat_id.0) {
            if let Err(e) = send_text(bot, ChatId(target), &text).await {
                tracing::warn!(target, error = %e, "couldn't deliver a notice");
            }
        }
    }
    Ok(())
}

/// Each person's packs (their business's Friday apps and their role), kept
/// ten minutes so the buttons cost no Friday call per message.
/// (packs, when read, language) per chat.
type PackCache = std::collections::HashMap<i64, (telegram_ux::Packs, std::time::Instant, String)>;
static PACKS: std::sync::LazyLock<std::sync::Mutex<PackCache>> =
    std::sync::LazyLock::new(Default::default);

/// How long a person's buttons are kept. Friday tells Guss when they change
/// (POST /api/access-changed: an app, a role, a job), so this is only a
/// safety net for a missed push, not a poll.
const PACKS_KEPT: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// Friday says what people may do changed: everyone's buttons are read
/// again on their next message.
pub fn forget_all_packs() {
    if let Ok(mut m) = PACKS.lock() {
        m.clear();
    }
}

/// Drops a person's kept packs (they just linked: read them again).
fn forget_packs(chat: i64) {
    if let Ok(mut m) = PACKS.lock() {
        m.remove(&chat);
    }
}

fn packs_of(chat: i64) -> telegram_ux::Packs {
    PACKS
        .lock()
        .ok()
        .and_then(|m| m.get(&chat).map(|p| p.0))
        .unwrap_or_default()
}

/// Reads the person's packs again when the kept copy is older than ten minutes.
async fn refresh_packs(friday: Option<&FridayClient>, actor: &Actor, chat: i64, language: &str) {
    let fresh = PACKS
        .lock()
        .ok()
        .and_then(|m| m.get(&chat).map(|p| p.1.elapsed() < PACKS_KEPT))
        .unwrap_or(false);
    if fresh {
        return;
    }
    let money = actor.role.can(guss_core::people::Action::ReportWholeShop);
    let mut read_at = std::time::Instant::now();
    let packs = match friday {
        // Standalone Guss: its own stock and the report, no Friday apps.
        None => telegram_ux::Packs::standalone(money),
        Some(f) => match f.token_for_actor(&actor.id).await {
            Ok(Some(token)) => match f.get(&token, "/orgs/me/permissions").await {
                Ok(me) => telegram_ux::Packs::from_permissions(&me, money),
                Err(e) => {
                    // Friday didn't say (a kernel from before Friday #334 refuses
                    // Guss this route): what it knew, else the everyday buttons,
                    // never none; asked again in a minute, not ten.
                    tracing::warn!(error = %e, "couldn't read this person's permissions; keeping the everyday buttons");
                    read_at = read_at
                        .checked_sub(PACKS_KEPT - std::time::Duration::from_secs(60))
                        .unwrap_or(read_at);
                    PACKS
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&chat).map(|p| p.0))
                        .filter(|p| p.sell || p.stock_in || p.parcels)
                        .unwrap_or(telegram_ux::Packs::standalone(money))
                }
            },
            _ => telegram_ux::Packs::standalone(money),
        },
    };
    if let Ok(mut m) = PACKS.lock() {
        m.insert(chat, (packs, read_at, language.to_string()));
    }
}

/// The language this chat's person was last answered in.
fn language_of(chat: i64) -> String {
    PACKS
        .lock()
        .ok()
        .and_then(|m| m.get(&chat).map(|p| p.2.clone()))
        .unwrap_or_default()
}

/// The message-box buttons for this chat's person (scan page + their packs).
fn scan_markup(chat: i64, language: &str) -> Option<teloxide::types::ReplyMarkup> {
    let url = std::env::var("GUSS_CHANNEL__TELEGRAM_SCAN_URL").unwrap_or_default();
    telegram_ux::main_keyboard(url.trim(), language, packs_of(chat)).map(Into::into)
}

/// The buttons for what comes after a scan: how the customer pays, what
/// to do with a checked product, or the scan buttons for the next batch.
fn next_step(conversation_key: &str, language: &str) -> Option<teloxide::types::ReplyMarkup> {
    let chat: i64 = conversation_key.parse().unwrap_or_default();
    if crate::basket::waiting(conversation_key) {
        Some(telegram_ux::pay_keyboard(language).into())
    } else if crate::basket::last_checked(conversation_key).is_some() {
        Some(telegram_ux::check_keyboard(language).into())
    } else {
        scan_markup(chat, language)
    }
}

/// A reply with the buttons for the next step (owner, 2026-11-22: scans
/// must be guided, never a dead end).
async fn send_guided(
    bot: &Bot,
    chat_id: ChatId,
    text: &str,
    markup: Option<teloxide::types::ReplyMarkup>,
) -> Result<(), TelegramError> {
    let Some(markup) = markup else {
        return send_text(bot, chat_id, text).await;
    };
    bot.send_message(chat_id, text)
        .reply_markup(markup)
        .await
        .map_err(|e| TelegramError::Api(e.to_string()))?;
    Ok(())
}

/// A plain reply, with the person's message-box buttons (so they follow the
/// business's packs without a message of their own).
async fn send_text(bot: &Bot, chat_id: ChatId, text: &str) -> Result<(), TelegramError> {
    let mut msg = bot.send_message(chat_id, text);
    if chat_id.is_user()
        && let Some(buttons) = scan_markup(chat_id.0, &language_of(chat_id.0))
    {
        msg = msg.reply_markup(buttons);
    }
    msg.await.map_err(|e| TelegramError::Api(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_paused_business_is_told_why_not_that_friday_is_down() {
        let paused = super::who_failed("en", r#"Friday answered 402: {"code":"suspended"}"#);
        assert!(paused.contains("paused"), "{paused}");
        let away = super::who_failed("en", "Friday couldn't be reached: timeout");
        assert!(!away.contains("paused"), "{away}");
    }

    #[tokio::test]
    async fn friday_saying_access_changed_drops_the_kept_buttons() {
        let owner = Actor::new("telegram:5151", "Owner", Role::Owner);
        refresh_packs(None, &owner, 5151, "en").await;
        assert!(packs_of(5151).sell, "kept after the first message");
        forget_all_packs();
        assert_eq!(
            packs_of(5151),
            telegram_ux::Packs::default(),
            "read again on the next message"
        );
    }

    #[tokio::test]
    async fn buttons_never_vanish_when_friday_wont_say_what_someone_may_do() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/guss/svc/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"token": "tok", "expires_in": 600})),
            )
            .mount(&server)
            .await;
        // A Friday from before #334: Guss tokens reach app routes only.
        Mock::given(method("GET"))
            .and(path("/orgs/me/permissions"))
            .respond_with(
                ResponseTemplate::new(403).set_body_json(
                    serde_json::json!({"error": "guss tokens only reach app routes"}),
                ),
            )
            .mount(&server)
            .await;
        let friday = FridayClient::new(server.uri(), "fgs_key");
        let owner = Actor::new("telegram:4242", "Owner", Role::Owner);
        refresh_packs(Some(&friday), &owner, 4242, "en").await;
        let p = packs_of(4242);
        assert!(p.sell && p.stock_in, "the everyday buttons stay: {p:?}");
        assert!(p.money, "an owner keeps How are we doing");
    }

    #[test]
    fn a_refusal_names_the_app_and_what_guss_needs() {
        assert_eq!(
            no_access("guss has no write access to hospitality (an admin sets it in Friday: Integrations, Guss)").as_deref(),
            Some("Guss may not change things in Hospitality yet. The owner allows it in Friday: Apps & integrations, Guss, Hospitality: write.")
        );
        assert_eq!(
            no_access("guss has no read access to inventory (an admin sets it in Friday: Integrations, Guss)").as_deref(),
            Some("Guss may not read Inventory yet. The owner allows it in Friday: Apps & integrations, Guss, Inventory: read.")
        );
        assert_eq!(no_access("view-only members can't change anything"), None);
        let refused = crate::friday::FridayError::Forbidden(
            "guss has no write access to fleets (...)".into(),
        );
        assert!(delivery_error("WB-1", refused).contains("Fleets: write"));
    }

    #[tokio::test]
    async fn a_parcel_batch_says_what_happened_to_each() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/fleets/parcels/scan"))
            .and(body_partial_json(
                serde_json::json!({"code": "WB-1", "action": "out"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "p1"})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/fleets/parcels/scan"))
            .and(body_partial_json(serde_json::json!({"code": "WB-9"})))
            .respond_with(
                ResponseTemplate::new(404).set_body_json(
                    serde_json::json!({"detail": "no parcel WB-9; scan it in first"}),
                ),
            )
            .mount(&server)
            .await;
        let friday = FridayClient::new(server.uri(), "fgs_key");
        let codes = vec![("WB-1".to_string(), 1.0), ("WB-9".to_string(), 1.0)];
        assert_eq!(
            parcels(&friday, "tok", "out", &codes).await,
            "WB-1: out for delivery, with you
WB-9: not done, no parcel WB-9; scan it in first"
        );
    }

    use super::*;
    use async_trait::async_trait;
    use guss_core::domain::BusinessProfile;
    use guss_llm::{JsonCompletionRequest, LlmError, LlmProvider};
    use guss_nlu::Nlu;
    use guss_store::SqliteStore;
    use serde_json::{Value, json};
    use teloxide::types::Message;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct EmptyProvider;

    #[async_trait]
    impl LlmProvider for EmptyProvider {
        async fn complete_json(&self, _req: JsonCompletionRequest) -> Result<Value, LlmError> {
            Ok(json!({"events": [{"kind": "note", "text": "noted"}]}))
        }
    }

    fn sample_message_json(message_id: i32, chat_id: i64, text: &str) -> Value {
        json!({
            "message_id": message_id,
            "date": 1700000000,
            "chat": {"id": chat_id, "type": "private", "first_name": "Test"},
            "from": {"id": chat_id, "is_bot": false, "first_name": "Test"},
            "text": text,
        })
    }

    async fn test_orchestrator() -> Orchestrator<EmptyProvider, SqliteStore> {
        let store = Arc::new(SqliteStore::connect("sqlite::memory:").await.unwrap());
        let business = BusinessProfile {
            id: uuid::Uuid::new_v4(),
            name: "Acme Shop".into(),
            default_currency: "USD".into(),
            language: "en".into(),
            timezone: "UTC".into(),
        };
        let nlu = Nlu::new(EmptyProvider, "en");
        Orchestrator::new(nlu, store, business)
    }

    #[tokio::test]
    async fn redelivered_message_is_not_replied_to_twice() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(wiremock::matchers::path_regex("(?i)sendmessage$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": sample_message_json(1, 42, "reply")
            })))
            .expect(1) // exactly one send, even though handle_message runs twice on the same update
            .mount(&server)
            .await;

        let bot = Bot::new("TEST_TOKEN").set_api_url(server.uri().parse().unwrap());
        let orchestrator = Arc::new(test_orchestrator().await);
        let voice = VoiceSupport::default();

        let message: Message =
            serde_json::from_value(sample_message_json(7, 42, "slow day today")).unwrap();

        let access = TelegramAccess::default();
        handle_message(&orchestrator, &voice, &bot, &access, None, message.clone())
            .await
            .unwrap();
        handle_message(&orchestrator, &voice, &bot, &access, None, message)
            .await
            .unwrap();

        server.verify().await;
    }

    async fn sent_texts(server: &MockServer) -> Vec<String> {
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()).map(str::to_string))
            .collect()
    }

    #[tokio::test]
    async fn stranger_is_refused_and_nothing_is_recorded() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": sample_message_json(1, 42, "reply")
            })))
            .mount(&server)
            .await;
        let bot = Bot::new("TEST_TOKEN").set_api_url(server.uri().parse().unwrap());
        let orchestrator = Arc::new(test_orchestrator().await);
        let access = TelegramAccess {
            manager_user_ids: vec![],
            owner_chat_id: Some(10),
            allowed_user_ids: vec![],
            friday_only: false,
        };
        let message: Message =
            serde_json::from_value(sample_message_json(7, 42, "sold 3 rice at 120")).unwrap();

        handle_message(
            &orchestrator,
            &VoiceSupport::default(),
            &bot,
            &access,
            None,
            message,
        )
        .await
        .unwrap();

        let texts = sent_texts(&server).await;
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].contains("private") && texts[0].contains("42"),
            "{}",
            texts[0]
        );
    }

    #[tokio::test]
    async fn start_welcomes_an_allowed_user_without_recording() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": sample_message_json(1, 42, "reply")
            })))
            .mount(&server)
            .await;
        let bot = Bot::new("TEST_TOKEN").set_api_url(server.uri().parse().unwrap());
        let orchestrator = Arc::new(test_orchestrator().await);
        let access = TelegramAccess {
            manager_user_ids: vec![],
            owner_chat_id: Some(42),
            allowed_user_ids: vec![],
            friday_only: false,
        };
        let message: Message =
            serde_json::from_value(sample_message_json(8, 42, "/start")).unwrap();

        handle_message(
            &orchestrator,
            &VoiceSupport::default(),
            &bot,
            &access,
            None,
            message,
        )
        .await
        .unwrap();

        let texts = sent_texts(&server).await;
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].starts_with("Hi Test!") && texts[0].contains("/report"),
            "{}",
            texts[0]
        );
    }

    const ORG: &str = "207a05e6-c6b0-4035-a475-e9ccb765d73e";

    /// Builds the test shop for the shared Guss and counts how often.
    struct TestFactory {
        uri: String,
        builds: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl crate::shared::TenantFactory<EmptyProvider, SqliteStore> for TestFactory {
        async fn build(
            &self,
            b: &crate::friday::SharedBusiness,
        ) -> Result<crate::shared::Tenant<EmptyProvider, SqliteStore>, String> {
            self.builds
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::shared::Tenant {
                orchestrator: Arc::new(test_orchestrator().await),
                friday: Arc::new(FridayClient::for_org(&self.uri, "fgs_shared_k", &b.org_id)),
            })
        }
    }

    /// The shared bot: a stranger is told how to link, a Friday outage
    /// makes nobody an owner, a linked person reaches their business's
    /// Guss (built once) and its calls to Friday name that business.
    #[tokio::test]
    async fn shared_bot_routes_each_person_to_their_business() {
        use wiremock::matchers::{body_partial_json, path, path_regex};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path_regex("(?i)sendmessage$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": sample_message_json(1, 42, "reply")
            })))
            .mount(&server)
            .await;
        let whois = |id: i64| {
            Mock::given(method("POST"))
                .and(path("/guss/svc/shared/whois"))
                .and(body_partial_json(json!({"telegram_id": id})))
        };
        whois(42)
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "org_id": ORG, "name": "Mama Amina", "currency": "KES", "time_zone": "Africa/Nairobi"
            })))
            .mount(&server)
            .await;
        whois(43)
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({"error": "not linked"})))
            .mount(&server)
            .await;
        // Friday is down for the people list: Guss must not fall back to
        // "no ids configured = anyone is the owner".
        Mock::given(method("GET"))
            .and(path("/guss/svc/people"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let factory = Arc::new(TestFactory {
            uri: server.uri(),
            builds: Default::default(),
        });
        let tenants = crate::shared::Tenants::new(
            Arc::new(FridayClient::new(server.uri(), "fgs_shared_k")),
            factory.clone(),
        );
        let bot = Bot::new("TEST_TOKEN").set_api_url(server.uri().parse().unwrap());
        let voice = VoiceSupport::default();
        let access = TelegramAccess {
            friday_only: true,
            ..TelegramAccess::default()
        };
        let say = |chat: i64, text: &str| -> Message {
            serde_json::from_value(sample_message_json(9, chat, text)).unwrap()
        };

        handle_shared(&tenants, &voice, &bot, &access, say(43, "sold 2 soda"))
            .await
            .unwrap();
        handle_shared(&tenants, &voice, &bot, &access, say(42, "sold 2 soda"))
            .await
            .unwrap();
        handle_shared(&tenants, &voice, &bot, &access, say(42, "sold 1 bread"))
            .await
            .unwrap();

        let texts = sent_texts(&server).await;
        assert!(texts[0].contains("Link my Telegram"), "{texts:?}");
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(
            texts[1..]
                .iter()
                .all(|t| t.contains("connect your Friday account")),
            "Friday was down, so Guss must refuse, not treat them as the owner: {texts:?}"
        );
        assert_eq!(
            factory.builds.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one business, built once"
        );
        let people_calls: Vec<_> = server
            .received_requests()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.url.path() == "/guss/svc/people")
            .collect();
        assert!(!people_calls.is_empty());
        assert!(
            people_calls.iter().all(|r| r
                .headers
                .get("x-friday-org")
                .and_then(|v| v.to_str().ok())
                == Some(ORG)),
            "calls for the business must name it"
        );
    }
}

#[cfg(test)]
mod poll_tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(3), Duration::from_secs(8));
        assert_eq!(backoff(9), Duration::from_secs(30));
    }
}
