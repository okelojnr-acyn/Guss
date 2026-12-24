//! Pack writes (docs/SKILL-PACKS.md), each confirmed with Yes/No buttons
//! before Friday is touched: "pilau finished" / "pilau back on" (Hospitality
//! menu), "log a leak in B3" (a Properties repair request) and "B3 paid
//! 25000 by mpesa" (rent paid, on Invoicing's rent bills, oldest first).

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    /// A dish on or off the menu.
    Dish { dish: String, on: bool },
    /// A repair request for a unit.
    Repair { unit: String, what: String },
    /// Rent received for a unit.
    RentPaid {
        unit: String,
        amount_cents: i64,
        method: String,
    },
}

fn words(text: &str) -> String {
    let t: String = text
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A unit code: short, with a digit ("B3", "12", "A-4"), never a phone.
fn unit_code(w: &str) -> bool {
    w.len() <= 6 && w.chars().any(|c| c.is_ascii_digit()) && !w.chars().all(|c| c == '-')
}

pub fn parse(text: &str) -> Option<Write> {
    // "25,000": thousands commas aren't word breaks.
    let t = words(&text.replace(',', ""));
    // Rent: "<unit> paid <amount> [by|via|kwa] [mpesa|cash|bank]".
    let w: Vec<&str> = t.split(' ').collect();
    if w.len() >= 3 && unit_code(w[0]) && w[1] == "paid" {
        let amount: f64 = w[2].replace(',', "").parse().ok()?;
        let method = w[3..]
            .iter()
            .find_map(|m| match *m {
                "mpesa" | "m-pesa" => Some("mpesa"),
                "cash" | "taslimu" => Some("cash"),
                "bank" | "transfer" => Some("bank"),
                "card" => Some("card"),
                _ => None,
            })
            .unwrap_or("cash");
        return (amount > 0.0).then(|| Write::RentPaid {
            unit: w[0].to_uppercase(),
            amount_cents: (amount * 100.0).round() as i64,
            method: method.into(),
        });
    }
    // Repair: "log|report <what> in|at|for <unit>".
    for verb in ["log ", "report ", "repair "] {
        if let Some(rest) = t.strip_prefix(verb) {
            for at in [" in ", " at ", " for "] {
                if let Some((what, unit)) = rest.rsplit_once(at)
                    && unit_code(unit)
                {
                    let what = what
                        .strip_prefix("a ")
                        .or_else(|| what.strip_prefix("an "))
                        .unwrap_or(what);
                    if !what.is_empty() {
                        return Some(Write::Repair {
                            unit: unit.to_uppercase(),
                            what: what.to_string(),
                        });
                    }
                }
            }
        }
    }
    // Menu: "[mark] pilau finished|sold out|off" / "[mark] pilau back on|available".
    let dish_t = t.strip_prefix("mark ").unwrap_or(&t);
    const OFF: &[&str] = &[
        " finished",
        " is finished",
        " sold out",
        " is sold out",
        " off the menu",
        " imeisha",
        " is off",
    ];
    const ON: &[&str] = &[
        " back on",
        " is back",
        " available",
        " is available",
        " back on the menu",
    ];
    for (ends, on) in [(OFF, false), (ON, true)] {
        for e in ends {
            if let Some(dish) = dish_t.strip_suffix(e) {
                let dish = dish.strip_suffix(" as").unwrap_or(dish).trim();
                // "what's sold out" is the question, "sold 3 pilau" a sale.
                if !dish.is_empty()
                    && !dish.starts_with("what")
                    && !dish.starts_with("sold ")
                    && !dish.chars().any(|c| c.is_ascii_digit())
                {
                    return Some(Write::Dish {
                        dish: dish.into(),
                        on,
                    });
                }
            }
        }
    }
    None
}

/// Rent `amount` over a lease's owed bills, oldest first: (bill id, cents).
/// None when it's more than they owe (say so, never overpay a bill).
pub fn spread(owed_oldest_first: &[(String, i64)], amount: i64) -> Option<Vec<(String, i64)>> {
    let total: i64 = owed_oldest_first.iter().map(|b| b.1).sum();
    if amount > total || amount <= 0 {
        return None;
    }
    let mut left = amount;
    let mut out = Vec::new();
    for (id, owed) in owed_oldest_first {
        if left == 0 {
            break;
        }
        let pay = left.min(*owed);
        out.push((id.clone(), pay));
        left -= pay;
    }
    Some(out)
}

/// A lease's owed rent bills, oldest first.
pub fn owed_bills(lease_id: &Value, bills: &Value) -> Vec<(String, i64)> {
    let mut b: Vec<&Value> = bills
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["source"] == "properties" && b["source_ref"] == *lease_id)
        .filter(|b| b["status"] == "sent" && b["balance_cents"].as_i64().unwrap_or(0) > 0)
        .collect();
    b.sort_by_key(|b| b["due_at"].as_str().unwrap_or("").to_string());
    b.iter()
        .map(|b| {
            (
                b["id"].as_str().unwrap_or("").to_string(),
                b["balance_cents"].as_i64().unwrap_or(0),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_are_recognised_and_sales_never_are() {
        assert_eq!(
            parse("B3 paid 25,000 by M-Pesa"),
            Some(Write::RentPaid {
                unit: "B3".into(),
                amount_cents: 2_500_000,
                method: "mpesa".into()
            })
        );
        assert_eq!(
            parse("12 paid 800"),
            Some(Write::RentPaid {
                unit: "12".into(),
                amount_cents: 80_000,
                method: "cash".into()
            })
        );
        assert_eq!(
            parse("Log a leak in B3"),
            Some(Write::Repair {
                unit: "B3".into(),
                what: "leak".into()
            })
        );
        assert_eq!(
            parse("report broken window at A12"),
            Some(Write::Repair {
                unit: "A12".into(),
                what: "broken window".into()
            })
        );
        assert_eq!(
            parse("mark pilau finished"),
            Some(Write::Dish {
                dish: "pilau".into(),
                on: false
            })
        );
        assert_eq!(
            parse("Beef stew sold out"),
            Some(Write::Dish {
                dish: "beef stew".into(),
                on: false
            })
        );
        assert_eq!(
            parse("pilau back on"),
            Some(Write::Dish {
                dish: "pilau".into(),
                on: true
            })
        );
        for q in [
            "what's sold out",
            "sold out",
            "sold 3 pilau",
            "John paid 500",
            "paid 500",
            "report month",
            "report this week",
            "nimeuza mchele 3",
            "0712345678 paid 500",
            "2 chapati finished",
        ] {
            assert_eq!(parse(q), None, "{q}");
        }
    }

    #[test]
    fn rent_goes_to_the_oldest_bill_first_and_never_overpays() {
        let bills = json!([
            {"id": "dec", "source": "properties", "source_ref": "l1", "status": "sent", "balance_cents": 2_500_000, "due_at": "2026-12-05T00:00:00Z"},
            {"id": "nov", "source": "properties", "source_ref": "l1", "status": "sent", "balance_cents": 1_000_000, "due_at": "2026-11-05T00:00:00Z"},
            {"id": "paid", "source": "properties", "source_ref": "l1", "status": "paid", "balance_cents": 0}
        ]);
        let owed = owed_bills(&json!("l1"), &bills);
        assert_eq!(
            owed,
            vec![("nov".into(), 1_000_000), ("dec".into(), 2_500_000)]
        );
        assert_eq!(
            spread(&owed, 2_500_000),
            Some(vec![("nov".into(), 1_000_000), ("dec".into(), 1_500_000)])
        );
        assert_eq!(spread(&owed, 500_000), Some(vec![("nov".into(), 500_000)]));
        assert_eq!(spread(&owed, 3_600_000), None, "more than they owe");
    }
}
