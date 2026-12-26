//! The deliveries pack (Friday Fleets; docs/SKILL-PACKS.md): commands Guss
//! understands without the model, so they never cost an AI message and
//! never change how sales are read. A message is a delivery command only
//! with a parcel code in it: letters and digits with a dash ("WB-1042"), or
//! a number after "parcel", "order" or "#". Anything else -> None (the
//! model, as before).

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// "delivered WB-1042", "picked up WB-7", "WB-3 returned".
    Scan { code: String, action: &'static str },
    /// "where is WB-12", "WB-12 iko wapi".
    Where { code: String },
    /// "assign WB-12 to Otieno", "give parcel 12 to Otieno".
    Assign { code: String, driver: String },
}

pub fn parse(text: &str) -> Option<Command> {
    let t = text.trim().to_lowercase();
    let words: Vec<&str> = t
        .split(|c: char| c.is_whitespace() || c == ',' || c == '.' || c == '?' || c == '!')
        .filter(|w| !w.is_empty())
        .collect();
    let (at, code) = find_code(&words)?;
    let rest: Vec<&str> = words
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .map(|(_, w)| *w)
        .collect();
    let has = |ws: &[&str]| ws.iter().any(|w| rest.contains(w));
    let phrase = |p: &str| t.contains(p);

    if has(&["assign", "give"]) {
        // The driver: the words after "to" (or "kwa").
        let to = words.iter().rposition(|w| *w == "to" || *w == "kwa")?;
        let driver = words[to + 1..].join(" ");
        return (!driver.is_empty()).then_some(Command::Assign { code, driver });
    }
    if has(&["where", "wapi", "status"]) || phrase("where's") {
        return Some(Command::Where { code });
    }
    if has(&[
        "delivered",
        "dropped",
        "imefika",
        "nimefikisha",
        "imefikishwa",
    ]) {
        return Some(Command::Scan {
            code,
            action: "delivered",
        });
    }
    if has(&["returned", "rejected", "haikufika"])
        || phrase("couldn't deliver")
        || phrase("could not deliver")
    {
        return Some(Command::Scan {
            code,
            action: "returned",
        });
    }
    if phrase("picked up") || phrase("pick up") || has(&["taking", "nimechukua", "out"]) {
        return Some(Command::Scan {
            code,
            action: "out",
        });
    }
    if has(&["received", "arrived", "in"]) {
        return Some(Command::Scan { code, action: "in" });
    }
    None
}

/// The parcel code and its word's index: "wb-1042" (as typed, upper-cased)
/// or the number after "parcel"/"order"/"#".
fn find_code(words: &[&str]) -> Option<(usize, String)> {
    for (i, w) in words.iter().enumerate() {
        let w = w.trim_matches(|c: char| c == '(' || c == ')');
        if let Some(n) = w.strip_prefix('#')
            && !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
        {
            return Some((i, n.to_string()));
        }
        let (letters, digits) = (
            w.chars().any(|c| c.is_ascii_alphabetic()),
            w.chars().any(|c| c.is_ascii_digit()),
        );
        if letters
            && digits
            && w.contains('-')
            && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Some((i, w.to_uppercase()));
        }
        if (w == "parcel" || w == "order" || w == "kifurushi") && i + 1 < words.len() {
            let n = words[i + 1];
            if n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && n.chars().any(|c| c.is_ascii_digit())
            {
                return Some((i + 1, n.to_uppercase()));
            }
        }
    }
    None
}

/// "Juma K." and "juma k" are the same person (Friday's till names too).
pub fn name_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_delivery_commands() {
        let scan = |code: &str, action| {
            Some(Command::Scan {
                code: code.into(),
                action,
            })
        };
        assert_eq!(parse("delivered WB-1042"), scan("WB-1042", "delivered"));
        assert_eq!(parse("WB-1042 delivered."), scan("WB-1042", "delivered"));
        assert_eq!(parse("nimefikisha wb-7"), scan("WB-7", "delivered"));
        assert_eq!(parse("picked up parcel 12"), scan("12", "out"));
        assert_eq!(
            parse("couldn't deliver WB-3, gate locked"),
            scan("WB-3", "returned")
        );
        assert_eq!(parse("order 55 received"), scan("55", "in"));
        assert_eq!(
            parse("where is WB-12?"),
            Some(Command::Where {
                code: "WB-12".into()
            })
        );
        assert_eq!(
            parse("WB-12 iko wapi"),
            Some(Command::Where {
                code: "WB-12".into()
            })
        );
        assert_eq!(
            parse("assign order 12 to Otieno Juma"),
            Some(Command::Assign {
                code: "12".into(),
                driver: "otieno juma".into()
            })
        );
        assert_eq!(
            parse("give #88 to Wanjiru"),
            Some(Command::Assign {
                code: "88".into(),
                driver: "wanjiru".into()
            })
        );
    }

    #[test]
    fn leaves_sales_and_chat_to_the_model() {
        for text in [
            "sold 3 rice at 120",
            "bought 2 crates of soda",
            "delivered 5 bags of maize",
            "thanks",
            "where is the rice",
            "nimeuza mchele 3",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn names_compare_without_case_or_dots() {
        assert_eq!(name_key("Juma K."), name_key("juma k"));
    }
}
