//! Friday Host's shared Guss (owner 2026-12-24): one bot and one process
//! for every business on Friday Cloud that turned Guss on. Each business
//! keeps its own books (its own store and Orchestrator) and talks to
//! Friday with the shared key naming it; who a Telegram user is comes
//! from Friday (`whois`), never from this process.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use guss_core::store::Store;
use guss_llm::LlmProvider;
use tokio::sync::Mutex;

use crate::friday::{FridayClient, SharedBusiness};
use crate::orchestrator::Orchestrator;

/// How long a Telegram user -> business answer is kept. Friday's
/// access-changed push clears it sooner.
const WHO_TTL: Duration = Duration::from_secs(10 * 60);

/// One business on the shared Guss.
pub struct Tenant<P: LlmProvider, S: Store> {
    pub orchestrator: Arc<Orchestrator<P, S>>,
    pub friday: Arc<FridayClient>,
}

/// Builds a business's Guss (store, model limits, Friday client, sync) the
/// first time it's needed. Lives in the app, which owns the settings.
#[async_trait::async_trait]
pub trait TenantFactory<P: LlmProvider, S: Store>: Send + Sync {
    async fn build(&self, business: &SharedBusiness) -> Result<Tenant<P, S>, String>;
}

pub struct Tenants<P: LlmProvider, S: Store> {
    /// The shared key with no business: redeems links, asks whois.
    pub router: Arc<FridayClient>,
    factory: Arc<dyn TenantFactory<P, S>>,
    // shortcut: a business's Guss stays in memory once built (a store pool
    // and a client each); evict idle ones when hundreds share one machine.
    built: Mutex<HashMap<String, Arc<Tenant<P, S>>>>,
    who: Mutex<HashMap<i64, (Instant, SharedBusiness)>>,
}

impl<P, S> Tenants<P, S>
where
    P: LlmProvider + Send + Sync + 'static,
    S: Store + Send + Sync + 'static,
{
    pub fn new(router: Arc<FridayClient>, factory: Arc<dyn TenantFactory<P, S>>) -> Self {
        Self {
            router,
            factory,
            built: Mutex::new(HashMap::new()),
            who: Mutex::new(HashMap::new()),
        }
    }

    /// The business this Telegram user works in, None when they aren't
    /// linked to one that uses the shared Guss. Not-linked isn't kept, so
    /// someone who links in Friday is known at their next message.
    pub async fn of_user(&self, telegram_id: i64) -> Result<Option<Arc<Tenant<P, S>>>, String> {
        let known = self
            .who
            .lock()
            .await
            .get(&telegram_id)
            .filter(|(at, _)| at.elapsed() < WHO_TTL)
            .map(|(_, b)| b.clone());
        let business = match known {
            Some(b) => b,
            None => match self.router.whois(telegram_id).await {
                Ok(Some(b)) => {
                    self.who
                        .lock()
                        .await
                        .insert(telegram_id, (Instant::now(), b.clone()));
                    b
                }
                Ok(None) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            },
        };
        self.get(&business).await.map(Some)
    }

    /// A business's Guss, built if this is its first message since start.
    async fn get(&self, business: &SharedBusiness) -> Result<Arc<Tenant<P, S>>, String> {
        let mut built = self.built.lock().await;
        if let Some(t) = built.get(&business.org_id) {
            return Ok(t.clone());
        }
        let t = Arc::new(self.factory.build(business).await?);
        tracing::info!(org = %business.org_id, "shared Guss: business ready");
        built.insert(business.org_id.clone(), t.clone());
        Ok(t)
    }

    /// Only a business already running here (Friday's pushes and web
    /// calls name it by id; one not built yet has nothing to update).
    pub async fn built(&self, org_id: &str) -> Option<Arc<Tenant<P, S>>> {
        self.built.lock().await.get(org_id).cloned()
    }

    /// They just linked: ask Friday again at their next message.
    pub async fn forget_user(&self, telegram_id: i64) {
        self.who.lock().await.remove(&telegram_id);
    }

    /// Who works where may have changed (Friday's access-changed push).
    pub async fn forget_users(&self) {
        self.who.lock().await.clear();
    }
}

/// `org` is a business id Friday sent (X-Friday-Org): a UUID, nothing
/// that could walk out of the data folder when it names a file.
pub fn valid_org_id(org: &str) -> bool {
    uuid::Uuid::parse_str(org).is_ok_and(|u| u.hyphenated().to_string() == org)
}

#[cfg(test)]
mod tests {
    use super::valid_org_id;

    #[test]
    fn org_ids_are_plain_uuids() {
        assert!(valid_org_id("207a05e6-c6b0-4035-a475-e9ccb765d73e"));
        for bad in [
            "",
            "../x",
            "207a05e6-c6b0-4035-a475-e9ccb765d73e/../../etc",
            "207A05E6-C6B0-4035-A475-E9CCB765D73E",
            "207a05e6c6b04035a475e9ccb765d73e",
        ] {
            assert!(!valid_org_id(bad), "{bad}");
        }
    }
}
