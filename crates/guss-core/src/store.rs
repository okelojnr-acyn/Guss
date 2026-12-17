use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use thiserror::Error;
use uuid::Uuid;

use crate::domain::{BusinessEvent, BusinessProfile, Document, Item};
use crate::people::{Actor, Role};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(String),
    #[error("not found")]
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeWindow {
    /// Today, from the shop's midnight.
    Day,
    /// This week so far, from Monday.
    Week,
    /// This month so far, from the 1st.
    Month,
    /// This month and the two before it.
    Quarter,
    /// Last week, Monday to Sunday (the Monday report).
    LastWeek,
    /// Last month, 1st to last day (the report on the 1st).
    LastMonth,
}

impl TimeWindow {
    /// A period as people say it, in English, Indonesian or Swahili:
    /// "month", "this month", "last month", "3 months", "bulan lalu",
    /// "mwezi huu". None for anything else.
    pub fn parse(word: &str) -> Option<TimeWindow> {
        let w: String = word
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        Some(match w.as_str() {
            "today" | "day" | "hari" | "hariini" | "leo" => TimeWindow::Day,
            "week" | "thisweek" | "minggu" | "mingguini" | "wiki" | "wikihii" => TimeWindow::Week,
            "month" | "thismonth" | "bulan" | "bulanini" | "mwezi" | "mwezihuu" => {
                TimeWindow::Month
            }
            "quarter" | "3months" | "threemonths" | "last3months" | "3bulan" | "miezi3"
            | "miezimitatu" => TimeWindow::Quarter,
            "lastweek" | "minggulalu" | "wikiiliyopita" => TimeWindow::LastWeek,
            "lastmonth" | "bulanlalu" | "mweziuliopita" => TimeWindow::LastMonth,
            _ => return None,
        })
    }

    /// Rolling start in UTC (store tests and `list_events`).
    pub fn start(self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.range_in(now, "UTC").0
    }

    /// Start in the shop's own calendar. An unknown time zone counts as UTC.
    pub fn start_in(self, now: DateTime<Utc>, timezone: &str) -> DateTime<Utc> {
        self.range_in(now, timezone).0
    }

    /// The first and last day the window covers, in the shop's calendar.
    pub fn days_in(self, now: DateTime<Utc>, timezone: &str) -> (NaiveDate, NaiveDate) {
        use chrono::{Datelike, Days, Months};
        let tz: chrono_tz::Tz = timezone.trim().parse().unwrap_or(chrono_tz::UTC);
        let today = now.with_timezone(&tz).date_naive();
        let monday = today - Days::new(u64::from(today.weekday().num_days_from_monday()));
        let first = today.with_day(1).expect("the 1st exists");
        match self {
            TimeWindow::Day => (today, today),
            TimeWindow::Week => (monday, today),
            TimeWindow::Month => (first, today),
            TimeWindow::Quarter => (first - Months::new(2), today),
            TimeWindow::LastWeek => (monday - Days::new(7), monday - Days::new(1)),
            TimeWindow::LastMonth => (first - Months::new(1), first - Days::new(1)),
        }
    }

    /// `[start, end)` in UTC: from the first day's midnight to the midnight
    /// after the last day (later than now for windows that run to today).
    pub fn range_in(self, now: DateTime<Utc>, timezone: &str) -> (DateTime<Utc>, DateTime<Utc>) {
        use chrono::{Days, TimeZone};
        let tz: chrono_tz::Tz = timezone.trim().parse().unwrap_or(chrono_tz::UTC);
        let midnight = |day: NaiveDate| {
            let m = day.and_hms_opt(0, 0, 0).expect("midnight exists");
            // Where midnight doesn't exist or happens twice (DST), take the
            // earliest instant that day.
            tz.from_local_datetime(&m)
                .earliest()
                .unwrap_or_else(|| tz.from_utc_datetime(&m))
                .with_timezone(&Utc)
        };
        let (first, last) = self.days_in(now, timezone);
        (midnight(first), midnight(last + Days::new(1)))
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn today_starts_at_the_shops_midnight() {
        // 02:30 in Nairobi (UTC+3) is 23:30 UTC the day before.
        let now = Utc.with_ymd_and_hms(2026, 11, 14, 23, 30, 0).unwrap();
        assert_eq!(
            TimeWindow::Day.start_in(now, "Africa/Nairobi"),
            Utc.with_ymd_and_hms(2026, 11, 14, 21, 0, 0).unwrap()
        );
        assert_eq!(
            TimeWindow::Day.start_in(now, "UTC"),
            Utc.with_ymd_and_hms(2026, 11, 14, 0, 0, 0).unwrap()
        );
        assert_eq!(
            TimeWindow::Week.start_in(now, "Africa/Nairobi"),
            Utc.with_ymd_and_hms(2026, 11, 8, 21, 0, 0).unwrap()
        );
        assert_eq!(
            TimeWindow::Day.start_in(now, "Not/AZone"),
            Utc.with_ymd_and_hms(2026, 11, 14, 0, 0, 0).unwrap()
        );
    }

    #[test]
    fn periods_parse_in_each_language() {
        assert_eq!(TimeWindow::parse("Last month"), Some(TimeWindow::LastMonth));
        assert_eq!(TimeWindow::parse("last_month"), Some(TimeWindow::LastMonth));
        assert_eq!(TimeWindow::parse("3 months"), Some(TimeWindow::Quarter));
        assert_eq!(TimeWindow::parse("mwezi huu"), Some(TimeWindow::Month));
        assert_eq!(TimeWindow::parse("bulan lalu"), Some(TimeWindow::LastMonth));
        assert_eq!(TimeWindow::parse("leo"), Some(TimeWindow::Day));
        assert_eq!(TimeWindow::parse("year"), None);
    }

    #[test]
    fn month_is_this_month_and_last_month_is_the_one_before() {
        // 17 Dec 2026, 10:00 in Nairobi.
        let now = Utc.with_ymd_and_hms(2026, 12, 17, 7, 0, 0).unwrap();
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        let tz = "Africa/Nairobi";
        assert_eq!(
            TimeWindow::Month.days_in(now, tz),
            (d(2026, 12, 1), d(2026, 12, 17))
        );
        assert_eq!(
            TimeWindow::Week.days_in(now, tz),
            (d(2026, 12, 14), d(2026, 12, 17))
        );
        assert_eq!(
            TimeWindow::Quarter.days_in(now, tz),
            (d(2026, 10, 1), d(2026, 12, 17))
        );
        assert_eq!(
            TimeWindow::LastMonth.days_in(now, tz),
            (d(2026, 11, 1), d(2026, 11, 30))
        );
        assert_eq!(
            TimeWindow::LastWeek.days_in(now, tz),
            (d(2026, 12, 7), d(2026, 12, 13))
        );
        // Last month ends at the shop's midnight on the 1st.
        assert_eq!(
            TimeWindow::LastMonth.range_in(now, tz).1,
            Utc.with_ymd_and_hms(2026, 11, 30, 21, 0, 0).unwrap()
        );
        // January: last month is December of the year before.
        let jan = Utc.with_ymd_and_hms(2027, 1, 1, 9, 0, 0).unwrap();
        assert_eq!(
            TimeWindow::LastMonth.days_in(jan, "UTC"),
            (d(2026, 12, 1), d(2026, 12, 31))
        );
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StockLevel {
    pub item_name: String,
    pub current_quantity: f64,
    pub reorder_threshold: Option<f64>,
}

/// One entry in the journal: an event with who recorded it and, if it no
/// longer counts, who voided it and why. Nothing is ever deleted.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    /// Short number people use to refer to it ("/void 12").
    pub number: i64,
    pub event: BusinessEvent,
    pub recorded_by: Option<String>,
    /// "telegram:12345", "web", ... (who to act as when syncing).
    pub recorded_by_id: Option<String>,
    pub recorded_by_role: Option<Role>,
    pub voided: Option<Voided>,
    /// Why this entry isn't in Friday (yet), if it isn't.
    pub sync_error: Option<String>,
}

/// An entry to send to Friday: record it, or reverse it (voided after it
/// was sent).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncItem {
    pub entry: JournalEntry,
    pub reverse: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Voided {
    pub by: String,
    pub reason: String,
    pub at: DateTime<Utc>,
}

/// Someone asked for an entry to stop counting; someone above decides.
#[derive(Debug, Clone, PartialEq)]
pub struct VoidRequest {
    pub number: i64,
    pub entry: i64,
    pub requested_by_id: String,
    pub requested_by: String,
    pub reason: String,
    pub requested_at: DateTime<Utc>,
}

/// Storage abstraction implemented by guss-store (SQLite by default,
/// Postgres optional). Business logic never depends on the concrete
/// database - only on this trait.
#[async_trait]
pub trait Store: Send + Sync {
    /// Saves an event with nobody recorded as its author.
    async fn save_event(&self, event: &BusinessEvent) -> Result<(), StoreError> {
        self.save_event_by(event, None).await
    }
    async fn save_event_by(
        &self,
        event: &BusinessEvent,
        author: Option<&Actor>,
    ) -> Result<(), StoreError>;
    /// Marks an event as no longer counting (totals, stock, reports skip
    /// it). Nothing is deleted: the entry, its author and the void stay in
    /// the journal. Voiding an already voided event changes nothing.
    async fn void_event(&self, id: Uuid, by: &Actor, reason: &str) -> Result<(), StoreError>;
    /// Newest first, voided entries included.
    async fn journal(&self, business_id: Uuid, limit: i64)
    -> Result<Vec<JournalEntry>, StoreError>;
    async fn journal_entry(
        &self,
        business_id: Uuid,
        number: i64,
    ) -> Result<Option<JournalEntry>, StoreError>;

    /// Sales, expenses and stock updates not yet in Friday, and voided ones
    /// whose reversal isn't, oldest first.
    async fn to_sync(&self, business_id: Uuid, limit: i64) -> Result<Vec<SyncItem>, StoreError>;
    async fn mark_synced(&self, id: Uuid, reverse: bool) -> Result<(), StoreError>;
    /// Puts an entry that was stopped for good (shown in /history as "not
    /// in Friday") back in the queue. False when entry `number` isn't one.
    async fn resend(&self, business_id: Uuid, number: i64) -> Result<bool, StoreError>;
    /// `permanent`: never retried (shown in /history); otherwise kept for
    /// the next attempt.
    async fn mark_sync_failed(
        &self,
        id: Uuid,
        error: &str,
        permanent: bool,
    ) -> Result<(), StoreError>;

    /// Returns the request's number.
    async fn request_void(
        &self,
        business_id: Uuid,
        entry: i64,
        by: &Actor,
        reason: &str,
    ) -> Result<i64, StoreError>;
    async fn pending_void_requests(
        &self,
        business_id: Uuid,
    ) -> Result<Vec<VoidRequest>, StoreError>;
    /// Closes a pending request (approved or not); returns it, or None if
    /// there is no such pending request.
    async fn decide_void_request(
        &self,
        business_id: Uuid,
        number: i64,
        by: &Actor,
        approved: bool,
    ) -> Result<Option<VoidRequest>, StoreError>;
    /// Counting entries from `since` on, oldest first.
    async fn list_events_since(
        &self,
        business_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<Vec<BusinessEvent>, StoreError>;
    /// Counting entries in a rolling window (the last 24 h, ...).
    async fn list_events(
        &self,
        business_id: Uuid,
        window: TimeWindow,
    ) -> Result<Vec<BusinessEvent>, StoreError> {
        self.list_events_since(business_id, window.start(Utc::now()))
            .await
    }
    async fn current_stock(&self, business_id: Uuid, item_name: &str) -> Result<f64, StoreError>;
    async fn low_stock_items(&self, business_id: Uuid) -> Result<Vec<StockLevel>, StoreError>;

    async fn save_document(&self, doc: &Document) -> Result<(), StoreError>;
    async fn search_documents(
        &self,
        business_id: Uuid,
        terms: &[String],
        limit: i64,
    ) -> Result<Vec<Document>, StoreError>;

    /// The shop's items and their units (insert or replace by name).
    async fn save_item(&self, business_id: Uuid, item: &Item) -> Result<(), StoreError>;
    async fn list_items(&self, business_id: Uuid) -> Result<Vec<Item>, StoreError>;

    async fn save_business_profile(&self, profile: &BusinessProfile) -> Result<(), StoreError>;
    async fn load_business_profile(&self) -> Result<Option<BusinessProfile>, StoreError>;

    /// Idempotency guard: records a provider message id as seen, returning
    /// `true` if it was newly recorded (process it) or `false` if it had
    /// already been seen (a webhook redelivery - skip it).
    async fn mark_message_processed(
        &self,
        source: &str,
        provider_message_id: &str,
    ) -> Result<bool, StoreError>;
}
