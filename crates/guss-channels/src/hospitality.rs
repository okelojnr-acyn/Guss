//! The hospitality pack (Friday Hospitality; docs/SKILL-PACKS.md):
//! "what's sold out?" and "pilau portions left" answered without the model.
//! Read-only; ordering and "mark pilau finished" come later.

use serde_json::Value;

/// Below this many portions a dish shows as "few left" (the web's FEW_PORTIONS).
const FEW_PORTIONS: i64 = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    /// "what's sold out?": dishes switched off or with no portions left.
    SoldOut,
    /// "portions left" (every counted dish) or "pilau portions left" (one).
    Portions(Option<String>),
}

fn words(text: &str) -> String {
    let t: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Questions only; "sold 3 pilau" or "how many rice left" (a stock
/// question for the model) never match.
pub fn parse(text: &str) -> Option<Ask> {
    let t = words(text);
    const SOLD_OUT: &[&str] = &[
        "whats sold out",
        "what is sold out",
        "what's sold out",
        "sold out",
        "anything sold out",
        "is anything sold out",
        "whats finished on the menu",
        "what is finished on the menu",
        // The message-box buttons (telegram_ux::PACK_BUTTONS).
        "habis",
        "imeisha",
    ];
    if SOLD_OUT.contains(&t.as_str()) {
        return Some(Ask::SoldOut);
    }
    if ["sisa porsi", "sahani zilizobaki"].contains(&t.as_str()) {
        return Some(Ask::Portions(None));
    }
    let rest = t
        .strip_prefix("how many ")
        .unwrap_or(&t)
        .strip_suffix(" left")
        .unwrap_or("");
    let dish = rest
        .strip_suffix("portions")
        .or_else(|| rest.strip_suffix("portion"))
        .or_else(|| rest.strip_suffix("plates"))
        // "how many portions of beef stew left"
        .or_else(|| rest.strip_prefix("portions of "))?
        .trim();
    Some(Ask::Portions((!dish.is_empty()).then(|| dish.to_string())))
}

/// "mpesa prompt table 4 0712 345 678", "send prompt for table 4 to
/// +254712345678": the table and the payer's phone. Needs "prompt" (or
/// "stk"), "table <name>" and a phone of 9-13 digits after the table.
pub fn prompt_table(text: &str) -> Option<(String, String)> {
    let t = text.to_lowercase();
    let words: Vec<&str> = t.split_whitespace().collect();
    if !words
        .iter()
        .any(|w| w.trim_matches(|c: char| !c.is_alphanumeric()) == "prompt" || *w == "stk")
    {
        return None;
    }
    let at = words.iter().position(|w| *w == "table")?;
    let table = words
        .get(at + 1)?
        .trim_matches(|c: char| !c.is_alphanumeric());
    let phone: String = words[at + 2..]
        .iter()
        .filter(|w| {
            w.chars()
                .all(|c| c.is_ascii_digit() || c == '+' || c == '-')
        })
        .flat_map(|w| w.chars().filter(|c| c.is_ascii_digit() || *c == '+'))
        .collect();
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    (!table.is_empty() && (9..=13).contains(&digits)).then(|| (table.to_string(), phone))
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Servings the stock still allows: the fewest any counted ingredient allows
/// (on hand, less what open bills promised, over one serving). None when
/// nothing in the recipe is counted. Same rule as the web's `portionsLeft`.
pub fn portions_left(
    dish: &Value,
    products: &[Value],
    orders: &[Value],
    menu: &[Value],
) -> Option<i64> {
    let promised = |pid: &str| -> f64 {
        orders
            .iter()
            .flat_map(|o| o["lines"].as_array().into_iter().flatten())
            .filter(|l| l["voided_at"].is_null())
            .filter_map(|l| {
                let m = menu.iter().find(|m| m["id"] == l["menu_item_id"])?;
                let per = m["recipe"]
                    .as_array()?
                    .iter()
                    .filter(|i| i["product_id"] == pid)
                    .filter_map(|i| num(&i["quantity"]))
                    .sum::<f64>();
                Some(per * num(&l["quantity"]).unwrap_or(0.0))
            })
            .sum()
    };
    let mut least: Option<i64> = None;
    for i in dish["recipe"].as_array().into_iter().flatten() {
        let pid = i["product_id"].as_str().unwrap_or("");
        let per = num(&i["quantity"]).unwrap_or(0.0);
        let Some(p) = products.iter().find(|p| p["id"] == pid) else {
            continue;
        };
        if p["track_inventory"] != true || per <= 0.0 {
            continue;
        }
        let have = num(&p["on_hand_qty"]).unwrap_or(0.0) - promised(pid);
        let n = ((have / per) + 1e-9).floor().max(0.0) as i64;
        least = Some(least.map_or(n, |l| l.min(n)));
    }
    least
}

/// The answer, from Friday's menu, products and open orders.
pub fn reply(ask: &Ask, menu: &Value, products: &Value, orders: &Value) -> String {
    let empty = Vec::new();
    let menu = menu.as_array().unwrap_or(&empty);
    let products = products.as_array().unwrap_or(&empty);
    let orders = orders.as_array().unwrap_or(&empty);
    let left = |m: &Value| portions_left(m, products, orders, menu);
    let name = |m: &Value| m["name"].as_str().unwrap_or("?").to_string();
    match ask {
        Ask::SoldOut => {
            let mut off = Vec::new();
            let mut none = Vec::new();
            let mut few = Vec::new();
            for m in menu {
                if m["available"] == false {
                    off.push(name(m));
                } else {
                    match left(m) {
                        Some(0) => none.push(name(m)),
                        Some(n) if n < FEW_PORTIONS => few.push(format!("{} ({n})", name(m))),
                        _ => {}
                    }
                }
            }
            if off.is_empty() && none.is_empty() && few.is_empty() {
                return "Nothing is sold out.".into();
            }
            let mut lines = Vec::new();
            if !none.is_empty() {
                lines.push(format!("Sold out (no stock): {}", none.join(", ")));
            }
            if !off.is_empty() {
                lines.push(format!("Switched off on the menu: {}", off.join(", ")));
            }
            if !few.is_empty() {
                lines.push(format!("Few left: {}", few.join(", ")));
            }
            lines.join("\n")
        }
        Ask::Portions(Some(dish)) => {
            let want = crate::deliveries::name_key(dish);
            let hits: Vec<&Value> = menu
                .iter()
                .filter(|m| {
                    crate::deliveries::name_key(m["name"].as_str().unwrap_or("")).starts_with(&want)
                })
                .collect();
            let exact: Vec<&Value> = hits
                .iter()
                .copied()
                .filter(|m| crate::deliveries::name_key(m["name"].as_str().unwrap_or("")) == want)
                .collect();
            let hits = if exact.len() == 1 { exact } else { hits };
            match hits.as_slice() {
                [] => format!("No dish called {dish} on the menu."),
                [m] => {
                    let off = if m["available"] == false {
                        " (switched off on the menu)"
                    } else {
                        ""
                    };
                    match left(m) {
                        Some(n) => format!("{}: {n} portions left{off}.", name(m)),
                        None => format!(
                            "{}: its ingredients aren't counted in Inventory{off}.",
                            name(m)
                        ),
                    }
                }
                more => format!(
                    "More than one dish matches {dish}: {}. Which one?",
                    more.iter().map(|m| name(m)).collect::<Vec<_>>().join(", ")
                ),
            }
        }
        Ask::Portions(None) => {
            let mut rows: Vec<(i64, String)> = menu
                .iter()
                .filter(|m| m["available"] != false)
                .filter_map(|m| left(m).map(|n| (n, name(m))))
                .collect();
            if rows.is_empty() {
                return "No dish has counted ingredients; add recipes in Friday, Hospitality, Menu.".into();
            }
            rows.sort();
            let mut lines = vec!["Portions left:".to_string()];
            lines.extend(rows.iter().take(15).map(|(n, d)| format!("- {d}: {n}")));
            if rows.len() > 15 {
                lines.push(format!(
                    "…and {} more in Friday, Hospitality.",
                    rows.len() - 15
                ));
            }
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asks_only() {
        assert_eq!(parse("What's sold out?"), Some(Ask::SoldOut));
        assert_eq!(parse("portions left"), Some(Ask::Portions(None)));
        assert_eq!(
            parse("Pilau portions left"),
            Some(Ask::Portions(Some("pilau".into())))
        );
        assert_eq!(
            parse("how many portions of beef stew left"),
            Some(Ask::Portions(Some("beef stew".into())))
        );
        for q in [
            "sold 3 pilau",
            "nimeuza mchele 3",
            "how many rice left",
            "sold out 2 chai",
            "thanks",
        ] {
            assert_eq!(parse(q), None, "{q}");
        }
    }

    #[test]
    fn table_prompt_needs_a_table_and_a_phone() {
        assert_eq!(
            prompt_table("mpesa prompt table 4 0712 345 678"),
            Some(("4".into(), "0712345678".into()))
        );
        assert_eq!(
            prompt_table("Send prompt for table T2 to +254712345678"),
            Some(("t2".into(), "+254712345678".into()))
        );
        for q in [
            "mpesa prompt table 4",
            "table 4 two chai",
            "prompt 0712345678",
            "sold 4 chai 0712345678",
        ] {
            assert_eq!(prompt_table(q), None, "{q}");
        }
    }

    fn fixture() -> (Value, Value, Value) {
        let menu = json!([
            {"id": "m1", "name": "Pilau", "available": true,
             "recipe": [{"product_id": "rice", "quantity": "0.25"}, {"product_id": "salt", "quantity": "0.01"}]},
            {"id": "m2", "name": "Chai", "available": true, "recipe": [{"product_id": "milk", "quantity": "0.2"}]},
            {"id": "m3", "name": "Chapati", "available": false, "recipe": []},
            {"id": "m4", "name": "Pilau Special", "available": true, "recipe": []}
        ]);
        let products = json!([
            {"id": "rice", "on_hand_qty": "3.000", "track_inventory": true},
            {"id": "salt", "on_hand_qty": "0", "track_inventory": false},
            {"id": "milk", "on_hand_qty": 0.3, "track_inventory": true}
        ]);
        // One open bill already holds two pilau: 3 kg - 0.5 kg = 10 portions.
        let orders = json!([{"lines": [
            {"menu_item_id": "m1", "quantity": 2, "voided_at": null},
            {"menu_item_id": "m2", "quantity": 1, "voided_at": "2026-12-24T10:00:00Z"}
        ]}]);
        (menu, products, orders)
    }

    #[test]
    fn portions_follow_the_web_rule() {
        let (menu, products, orders) = fixture();
        let one = |q| reply(&parse(q).unwrap(), &menu, &products, &orders);
        assert_eq!(one("pilau portions left"), "Pilau: 10 portions left.");
        assert_eq!(one("chai portions left"), "Chai: 1 portions left.");
        assert_eq!(
            one("ugali portions left"),
            "No dish called ugali on the menu."
        );
        assert_eq!(
            one("portions left"),
            "Portions left:\n- Chai: 1\n- Pilau: 10"
        );
        assert_eq!(
            one("sold out"),
            "Switched off on the menu: Chapati\nFew left: Chai (1)"
        );
        assert_eq!(
            reply(&Ask::SoldOut, &json!([]), &products, &orders),
            "Nothing is sold out."
        );
    }

    #[test]
    fn two_matches_ask() {
        let (menu, products, orders) = fixture();
        let menu2 = json!([menu[1], {"id": "m5", "name": "Chai Masala", "recipe": []}]);
        assert_eq!(
            reply(
                &Ask::Portions(Some("ch".into())),
                &menu2,
                &products,
                &orders
            ),
            "More than one dish matches ch: Chai, Chai Masala. Which one?"
        );
    }
}
