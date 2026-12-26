//! The restock pack (Friday Inventory `GET /api/inventory/restock`;
//! docs/SKILL-PACKS.md): "what should I buy?" answered without the model.

/// "what should I buy", "what do I need to restock", "nini ninunue",
/// "what's running low". Questions only: "bought 3 rice" never matches.
pub fn is_restock_question(text: &str) -> bool {
    let t: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    const ASKS: &[&str] = &[
        "what should i buy",
        "what do i need to buy",
        "what should i restock",
        "what do i need to restock",
        "what to restock",
        "what to buy",
        "whats running low",
        "what is running low",
        "running low",
        "low stock",
        "nini ninunue",
        "ninunue nini",
        "nini kimeisha",
        "yang harus dibeli",
    ];
    ASKS.iter()
        .any(|a| t == *a || t.starts_with(&format!("{a} ")))
}

/// The restock list as a short Telegram message, most urgent first.
pub fn reply(rows: &serde_json::Value) -> String {
    let Some(rows) = rows.as_array().filter(|r| !r.is_empty()) else {
        return "Nothing needs buying yet.".into();
    };
    let num = |v: &serde_json::Value| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    };
    let mut lines = vec!["To buy:".to_string()];
    for r in rows.iter().take(10) {
        let name = r["name"].as_str().unwrap_or("?");
        let left = num(&r["on_hand_qty"]).unwrap_or(0.0);
        let when = match num(&r["days_left"]) {
            Some(d) if d < 1.0 => ", runs out today".to_string(),
            Some(d) => format!(", about {} days left", d.round()),
            None => String::new(),
        };
        let soon = if r["flag"] == "soon" { " (soon)" } else { "" };
        lines.push(format!(
            "- {name}: {} left{when}{soon}, order {}",
            trim(left),
            r["order_units"].as_i64().unwrap_or(1)
        ));
    }
    if rows.len() > 10 {
        lines.push(format!(
            "…and {} more in Friday, Inventory.",
            rows.len() - 10
        ));
    }
    lines.join("\n")
}

fn trim(x: f64) -> String {
    if x.fract() == 0.0 {
        format!("{x:.0}")
    } else {
        format!("{x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asks_only() {
        for q in [
            "What should I buy?",
            "what do i need to restock",
            "nini ninunue",
            "low stock",
        ] {
            assert!(is_restock_question(q), "{q}");
        }
        for q in [
            "bought 3 rice",
            "sold 2 bread",
            "what did I sell today",
            "thanks",
        ] {
            assert!(!is_restock_question(q), "{q}");
        }
    }

    #[test]
    fn lists_most_urgent_first_as_friday_sent_it() {
        let rows = json!([
            {"name": "Cooking oil 500 ml", "on_hand_qty": "3.000", "flag": "now", "days_left": "0.5", "order_units": 2},
            {"name": "Milk", "on_hand_qty": 24, "flag": "soon", "days_left": 4.2, "order_units": 30}
        ]);
        assert_eq!(
            reply(&rows),
            "To buy:\n- Cooking oil 500 ml: 3 left, runs out today, order 2\n- Milk: 24 left, about 4 days left (soon), order 30"
        );
        assert_eq!(reply(&json!([])), "Nothing needs buying yet.");
    }
}
