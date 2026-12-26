//! The properties pack (Friday Properties; docs/SKILL-PACKS.md):
//! "who hasn't paid rent?" and "which units are empty?" answered without
//! the model. Read-only; payments and repair requests come later.

use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    /// Tenants with rent bills still open (Invoicing, source=properties).
    Unpaid,
    /// Units with no running lease.
    Empty,
}

pub fn parse(text: &str) -> Option<Ask> {
    let t: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    const UNPAID: &[&str] = &[
        "who hasnt paid rent",
        "who has not paid rent",
        "who owes rent",
        "who is owing rent",
        "whos late on rent",
        "who is late on rent",
        "unpaid rent",
        "rent arrears",
        "nani hajalipa kodi",
        "rent owed",
        "sewa belum dibayar",
        "kodi inayodaiwa",
    ];
    const EMPTY: &[&str] = &[
        "which units are empty",
        "which units are vacant",
        "what units are empty",
        "what units are vacant",
        "empty units",
        "vacant units",
        "vacancies",
        "nyumba gani ziko wazi",
        "unit kosong",
        "nyumba zilizo wazi",
    ];
    if UNPAID.contains(&t.as_str()) {
        Some(Ask::Unpaid)
    } else if EMPTY.contains(&t.as_str()) {
        Some(Ask::Empty)
    } else {
        None
    }
}

/// "send rent prompt to B3", "rent prompt B3", "prompt B3 for rent":
/// the unit whose tenant gets the M-Pesa prompt. Needs both "prompt" and
/// "rent"/"kodi" (a plain "M-Pesa prompt" is the till's basket), and the
/// unit is a short code with a digit (never a phone number).
pub fn prompt_unit(text: &str) -> Option<String> {
    let t = text.to_lowercase();
    let words: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    if !(has("prompt") || has("stk")) || !(has("rent") || has("kodi")) {
        return None;
    }
    words
        .iter()
        .rev()
        .find(|w| w.len() <= 6 && w.chars().any(|c| c.is_ascii_digit()) && **w != "m-pesa")
        .map(|w| w.to_uppercase())
}

/// A lease's oldest rent bill still owed.
pub fn oldest_owed<'a>(lease_id: &Value, bills: &'a Value) -> Option<&'a Value> {
    bills
        .as_array()?
        .iter()
        .filter(|b| b["source"] == "properties" && b["source_ref"] == *lease_id)
        .filter(|b| b["status"] == "sent" && b["balance_cents"].as_i64().unwrap_or(0) > 0)
        .min_by_key(|b| b["due_at"].as_str().unwrap_or("").to_string())
}

fn unit_title(u: &Value) -> String {
    let label = u["label"].as_str().unwrap_or("?");
    match u["property_name"].as_str().filter(|s| !s.is_empty()) {
        Some(p) => format!("{label}, {p}"),
        None => label.to_string(),
    }
}

/// "KES 25,000" (whole units; cents only when there are some).
pub fn money(cents: i64, currency: &str) -> String {
    let whole = (cents.abs() / 100).to_string();
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    let sign = if cents < 0 { "-" } else { "" };
    let frac = cents.abs() % 100;
    if frac == 0 {
        format!("{currency} {sign}{out}")
    } else {
        format!("{currency} {sign}{out}.{frac:02}")
    }
}

/// Who owes, most days late first (the web's `rentRows`).
pub fn unpaid(leases: &Value, units: &Value, bills: &Value, now: DateTime<Utc>) -> String {
    let empty = Vec::new();
    let units = units.as_array().unwrap_or(&empty);
    let bills = bills.as_array().unwrap_or(&empty);
    let mut rows: Vec<(i64, i64, String, String)> = Vec::new();
    for lease in leases.as_array().unwrap_or(&empty) {
        let mut open: Vec<&Value> = bills
            .iter()
            .filter(|b| b["source"] == "properties" && b["source_ref"] == lease["id"])
            .filter(|b| b["status"] == "sent" && b["balance_cents"].as_i64().unwrap_or(0) > 0)
            .collect();
        if open.is_empty() {
            continue;
        }
        open.sort_by_key(|b| b["due_at"].as_str().unwrap_or("").to_string());
        let owed: i64 = open
            .iter()
            .filter_map(|b| b["balance_cents"].as_i64())
            .sum();
        let late = open[0]["due_at"]
            .as_str()
            .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
            .map(|d| (now - d.with_timezone(&Utc)).num_days().max(0))
            .unwrap_or(0);
        let currency = open[0]["currency"].as_str().unwrap_or("KES").to_string();
        let unit = units
            .iter()
            .find(|u| u["id"] == lease["unit_id"])
            .map(unit_title)
            .unwrap_or_default();
        let who = lease["tenant_name"].as_str().unwrap_or("?");
        let line = match (unit.is_empty(), late) {
            (true, 0) => format!("- {who}: {}", money(owed, &currency)),
            (true, d) => format!("- {who}: {}, {d} days late", money(owed, &currency)),
            (false, 0) => format!("- {who} ({unit}): {}", money(owed, &currency)),
            (false, d) => format!(
                "- {who} ({unit}): {}, {d} days late",
                money(owed, &currency)
            ),
        };
        rows.push((late, owed, who.to_string(), line));
    }
    if rows.is_empty() {
        return "Everyone has paid their rent.".into();
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut lines = vec![format!("Rent owed ({}):", rows.len())];
    lines.extend(rows.into_iter().take(15).map(|r| r.3));
    lines.join("\n")
}

/// Units with no running lease.
pub fn vacant(units: &Value) -> String {
    let empty: Vec<String> = units
        .as_array()
        .into_iter()
        .flatten()
        .filter(|u| u["lease"].is_null())
        .map(|u| {
            let rent = u["rent_cents"]
                .as_i64()
                .filter(|c| *c > 0)
                .map(|c| format!(": {} a month", money(c, "KES")))
                .unwrap_or_default();
            format!("- {}{rent}", unit_title(u))
        })
        .collect();
    if empty.is_empty() {
        return "Every unit is let.".into();
    }
    let mut lines = vec![format!("Empty units ({}):", empty.len())];
    lines.extend(empty.iter().take(20).cloned());
    if empty.len() > 20 {
        lines.push(format!(
            "…and {} more in Friday, Properties.",
            empty.len() - 20
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asks_only() {
        assert_eq!(parse("Who hasn't paid rent?"), Some(Ask::Unpaid));
        assert_eq!(parse("nani hajalipa kodi"), Some(Ask::Unpaid));
        assert_eq!(parse("Which units are empty?"), Some(Ask::Empty));
        for q in [
            "B3 paid 25000 by mpesa",
            "sold 3 rice",
            "nimeuza mchele 3",
            "paid rent 12000",
        ] {
            assert_eq!(parse(q), None, "{q}");
        }
    }

    #[test]
    fn rent_prompt_needs_prompt_rent_and_a_unit() {
        assert_eq!(prompt_unit("send rent prompt to B3"), Some("B3".into()));
        assert_eq!(prompt_unit("Rent prompt b3"), Some("B3".into()));
        assert_eq!(prompt_unit("prompt A12 for rent"), Some("A12".into()));
        for q in [
            "M-Pesa prompt",
            "send mpesa prompt to 0712345678",
            "rent prompt to 0712345678",
            "B3 paid 25000 by mpesa",
            "who hasn't paid rent",
        ] {
            assert_eq!(prompt_unit(q), None, "{q}");
        }
        let bills = json!([
            {"source": "properties", "source_ref": "l1", "status": "sent", "balance_cents": 5, "due_at": "2026-12-05T00:00:00Z", "id": "new"},
            {"source": "properties", "source_ref": "l1", "status": "sent", "balance_cents": 5, "due_at": "2026-11-05T00:00:00Z", "id": "old"},
            {"source": "properties", "source_ref": "l1", "status": "paid", "balance_cents": 0, "due_at": "2026-10-05T00:00:00Z", "id": "paid"}
        ]);
        assert_eq!(oldest_owed(&json!("l1"), &bills).unwrap()["id"], "old");
        assert!(oldest_owed(&json!("l2"), &bills).is_none());
    }

    #[test]
    fn money_reads_like_a_person() {
        assert_eq!(money(2_500_000, "KES"), "KES 25,000");
        assert_eq!(money(123_456_789, "KES"), "KES 1,234,567.89");
        assert_eq!(money(50_000, "KES"), "KES 500");
    }

    #[test]
    fn who_owes_most_late_first() {
        let units = json!([
            {"id": "u1", "label": "B3", "property_name": "Palm Court", "lease": {"id": "l1"}},
            {"id": "u2", "label": "A1", "property_name": "Palm Court", "lease": null, "rent_cents": 1_800_000},
            {"id": "u3", "label": "C2", "property_name": "", "lease": {"id": "l2"}}
        ]);
        let leases = json!([
            {"id": "l1", "unit_id": "u1", "tenant_name": "Amina"},
            {"id": "l2", "unit_id": "u3", "tenant_name": "Otieno"},
            {"id": "l3", "unit_id": "u2", "tenant_name": "Paid Up"}
        ]);
        let bills = json!([
            {"source": "properties", "source_ref": "l1", "status": "sent", "balance_cents": 2_500_000,
             "due_at": "2026-12-05T00:00:00Z", "currency": "KES"},
            {"source": "properties", "source_ref": "l2", "status": "sent", "balance_cents": 1_000_000,
             "due_at": "2026-11-05T00:00:00Z", "currency": "KES"},
            {"source": "properties", "source_ref": "l2", "status": "sent", "balance_cents": 1_000_000,
             "due_at": "2026-12-05T00:00:00Z", "currency": "KES"},
            {"source": "properties", "source_ref": "l3", "status": "paid", "balance_cents": 0},
            {"source": "shop", "source_ref": "l3", "status": "sent", "balance_cents": 9_900}
        ]);
        let now = DateTime::parse_from_rfc3339("2026-12-24T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            unpaid(&leases, &units, &bills, now),
            "Rent owed (2):\n- Otieno (C2): KES 20,000, 49 days late\n- Amina (B3, Palm Court): KES 25,000, 19 days late"
        );
        assert_eq!(
            unpaid(&leases, &units, &json!([]), now),
            "Everyone has paid their rent."
        );
        assert_eq!(
            vacant(&units),
            "Empty units (1):\n- A1, Palm Court: KES 18,000 a month"
        );
    }
}
