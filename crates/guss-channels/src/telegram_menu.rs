//! Buttons instead of retyping: a menu command that needs a name, a period
//! or a number answers with buttons, and a tap runs the full command as if
//! the person had typed it.
//!
//! Security: a button never carries the command. Its callback data is a
//! random key ("m:<32 hex>") for an entry kept here, tied to the Telegram
//! user it was shown to, used once, gone after ten minutes. A tap is turned
//! back into that user's typed command and goes through the same checks as
//! any message (allowed users, role, their own Friday token), so a forged,
//! forwarded or stale button does nothing.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

const TTL: Duration = Duration::from_secs(600);
/// A runaway menu can't grow memory without end.
const MAX_ENTRIES: usize = 5_000;
const PREFIX: &str = "m:";

struct Entry {
    user: i64,
    command: String,
    until: Instant,
}

static MENU: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);

/// Keeps `command` for `user` and returns the button's callback data.
pub fn offer(user: i64, command: &str) -> String {
    let key = uuid::Uuid::new_v4().simple().to_string();
    let now = Instant::now();
    if let Ok(mut m) = MENU.lock() {
        m.retain(|_, e| e.until > now);
        if m.len() >= MAX_ENTRIES {
            m.clear(); // shortcut: drops live buttons under a flood; per-user caps if that ever happens
        }
        m.insert(
            key.clone(),
            Entry {
                user,
                command: command.to_string(),
                until: now + TTL,
            },
        );
    }
    format!("{PREFIX}{key}")
}

/// The command behind a tapped button, once, for the user it was made for.
pub fn take(user: i64, data: &str) -> Option<String> {
    let key = data.strip_prefix(PREFIX)?;
    let mut m = MENU.lock().ok()?;
    if m.get(key)?.user != user {
        return None;
    }
    let e = m.remove(key)?;
    (e.until > Instant::now()).then_some(e.command)
}

/// (user, action, until) per key.
type Stash = HashMap<String, (i64, serde_json::Value, Instant)>;
static STASH: LazyLock<Mutex<Stash>> = LazyLock::new(Default::default);

/// Keeps a resolved action waiting for `user`'s Yes; the key goes in
/// "/yes <key>" and "/no <key>" buttons.
pub fn stash(user: i64, action: serde_json::Value) -> String {
    let key = uuid::Uuid::new_v4().simple().to_string();
    let now = Instant::now();
    if let Ok(mut m) = STASH.lock() {
        m.retain(|_, e| e.2 > now);
        if m.len() >= MAX_ENTRIES {
            m.clear();
        }
        m.insert(key.clone(), (user, action, now + TTL));
    }
    key
}

/// The action behind "/yes <key>", once, for the user it was asked of.
pub fn claim(user: i64, key: &str) -> Option<serde_json::Value> {
    let mut m = STASH.lock().ok()?;
    if m.get(key.trim())?.0 != user {
        return None;
    }
    let (_, action, until) = m.remove(key.trim())?;
    (until > Instant::now()).then_some(action)
}

/// Yes / No under a question; Yes runs the stashed action, No drops it.
pub fn confirm(user: i64, action: serde_json::Value, yes: &str, no: &str) -> InlineKeyboardMarkup {
    let key = stash(user, action);
    InlineKeyboardMarkup::new([vec![
        InlineKeyboardButton::callback(yes, offer(user, &format!("/yes {key}"))),
        InlineKeyboardButton::callback(no, offer(user, &format!("/no {key}"))),
    ]])
}

/// One button per row: (label, command to run).
pub fn keyboard(user: i64, items: &[(String, String)]) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(items.iter().map(|(label, command)| {
        let label: String = label.chars().take(60).collect();
        vec![InlineKeyboardButton::callback(label, offer(user, command))]
    }))
}

fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// Names close to what was typed, best first, at most four: a typo
/// ("Otieon"), one name of two ("Juma" for "Juma Otieno"), or a missing
/// space. Never one picked silently: the caller offers them as buttons.
pub fn closest<'a>(typed: &str, names: &[&'a str]) -> Vec<&'a str> {
    use crate::deliveries::name_key;
    let want = name_key(typed);
    if want.is_empty() {
        return Vec::new();
    }
    // Two swapped letters are two edits; short names allow one, so "Ali" never offers "Abu".
    let len = want.chars().count();
    let allowed = if len <= 4 { 1 } else { (len / 3).max(2) };
    let mut scored: Vec<(usize, &str)> = names
        .iter()
        .filter_map(|n| {
            let whole = name_key(n);
            let words: Vec<String> = n.split_whitespace().map(name_key).collect();
            let score = if whole.contains(&want) || words.iter().any(|w| w.starts_with(&want)) {
                0
            } else {
                std::iter::once(&whole)
                    .chain(&words)
                    .map(|w| edits(&want, w))
                    .min()?
            };
            (score <= allowed).then_some((score, *n))
        })
        .collect();
    scored.sort();
    scored.into_iter().take(4).map(|(_, n)| n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_works_once_for_its_own_user() {
        let data = offer(42, "/paylink Juma Otieno");
        assert!(data.len() <= 64, "Telegram's callback data limit");
        assert!(
            !data.contains("Juma"),
            "the command never rides on the button"
        );
        assert_eq!(take(7, &data), None, "someone else's tap does nothing");
        assert_eq!(take(42, &data).as_deref(), Some("/paylink Juma Otieno"));
        assert_eq!(take(42, &data), None, "used once");
        assert_eq!(take(42, "m:forged"), None);
        assert_eq!(take(42, "/paylink Juma"), None);
    }

    #[test]
    fn a_stashed_action_is_claimed_once_by_its_user() {
        let key = stash(42, serde_json::json!({"kind": "rent"}));
        assert_eq!(claim(7, &key), None);
        assert_eq!(claim(42, &key), Some(serde_json::json!({"kind": "rent"})));
        assert_eq!(claim(42, &key), None);
        assert_eq!(claim(42, "made-up"), None);
    }

    #[test]
    fn close_names_cover_typos_and_half_names() {
        let names = [
            "Juma Otieno",
            "Amina Wanjiru",
            "Otieno Mwangi",
            "Pwani Builders",
        ];
        assert_eq!(closest("Otieon", &names), ["Juma Otieno", "Otieno Mwangi"]);
        assert_eq!(closest("amina", &names), ["Amina Wanjiru"]);
        assert_eq!(closest("PwaniBuilders", &names), ["Pwani Builders"]);
        assert_eq!(closest("Wanjru", &names), ["Amina Wanjiru"]);
        assert!(closest("Zebedee", &names).is_empty());
        assert!(closest("", &names).is_empty());
    }
}
