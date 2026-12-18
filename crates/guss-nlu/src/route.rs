//! What can be understood without a model: small talk, and the plainest
//! sale shapes about items the shop already has.

use crate::dto::{ExtractedEvent, ExtractedEvents};

/// "ok", "thanks", "asante", "👍": nothing to record and nothing asked.
pub fn is_small_talk(text: &str) -> bool {
    const WORDS: &[&str] = &[
        "ok",
        "okay",
        "okey",
        "k",
        "kk",
        "sawa",
        "poa",
        "fine",
        "cool",
        "nice",
        "good",
        "great",
        "thanks",
        "thank you",
        "thank u",
        "thx",
        "asante",
        "asante sana",
        "shukran",
        "terima kasih",
        "makasih",
        "hi",
        "hello",
        "hey",
        "habari",
        "mambo",
        "niaje",
        "halo",
        "good morning",
        "good evening",
        "good night",
        "yes",
        "noted",
        "alright",
        "baik",
        "siap",
    ];
    let t: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    // Only symbols or emoji: nothing a model could record either.
    t.is_empty() && !text.trim().is_empty() || WORDS.contains(&t.as_str())
}

/// "sold 3 rice at 120", "sold 3 rice @ 120 each", "sell 2 bread for 100",
/// in English only, one sale, whole numbers, about an item `known` names
/// (it returns the shop's own name). Anything else -> None (the model).
pub fn parse_simple_sale(
    text: &str,
    known: &dyn Fn(&str) -> Option<String>,
) -> Option<ExtractedEvents> {
    let lower = text.trim().to_lowercase();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    if words.last() == Some(&"each") {
        words.pop();
    }
    if words.len() < 5 || !matches!(words[0], "sold" | "sell") {
        return None;
    }
    let quantity = whole(words[1])?;
    let price = whole(words[words.len() - 1])?;
    let per_one = match words[words.len() - 2] {
        "at" | "@" => true,
        "for" => false,
        _ => return None,
    };
    let item_words = &words[2..words.len() - 2];
    if item_words.len() > 3
        || !item_words
            .iter()
            .all(|w| w.chars().all(|c| c.is_alphabetic() || c == '-'))
    {
        return None;
    }
    let item_name = known(&item_words.join(" "))?;
    Some(ExtractedEvents {
        events: vec![ExtractedEvent::Sale {
            item_name,
            quantity,
            unit: None,
            unit_price_major: per_one.then_some(price),
            total_major: (!per_one).then_some(price),
            currency: None,
            category: None,
            paid_by: None,
            credit_to: None,
        }],
        question: None,
        days_ago: None,
    })
}

fn whole(word: &str) -> Option<f64> {
    if word.is_empty() || word.len() > 9 || !word.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: f64 = word.parse().ok()?;
    (n > 0.0).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(name: &str) -> Option<String> {
        ["rice", "bread", "cooking oil"]
            .contains(&name)
            .then(|| name.to_string())
    }

    fn sale(text: &str) -> Option<(String, f64, Option<f64>, Option<f64>)> {
        let parsed = parse_simple_sale(text, &shop)?;
        match parsed.events.into_iter().next()? {
            ExtractedEvent::Sale {
                item_name,
                quantity,
                unit_price_major,
                total_major,
                ..
            } => Some((item_name, quantity, unit_price_major, total_major)),
            _ => None,
        }
    }

    #[test]
    fn plain_sales_of_known_items_parse() {
        assert_eq!(
            sale("sold 3 rice at 120"),
            Some(("rice".into(), 3.0, Some(120.0), None))
        );
        assert_eq!(
            sale("SOLD 2 Bread @ 60 each"),
            Some(("bread".into(), 2.0, Some(60.0), None))
        );
        assert_eq!(
            sale("sold 3 rice for 360"),
            Some(("rice".into(), 3.0, None, Some(360.0)))
        );
        assert_eq!(
            sale("sold 1 cooking oil at 350"),
            Some(("cooking oil".into(), 1.0, Some(350.0), None))
        );
    }

    #[test]
    fn anything_less_plain_goes_to_the_model() {
        for text in [
            "sold 3 sugar at 120",           // not in the shop's items
            "sold 3 bags of rice at 120",    // a unit
            "sold 3 rice at 1.5k",           // shorthand number
            "sold 3 rice at 1,200",          // separators
            "sold 3 rice at 120 usd",        // a currency
            "sold 3 rice at 120 yesterday",  // a date
            "sold 3 rice at 120 to john",    // credit
            "sold 3 rice at 120 cash",       // how it was paid
            "sold 3 rice and 2 bread at 60", // two sales
            "sold 0 rice at 120",
            "sold 3 rice at 0",
            "sld 3 rice at 120", // typos are the model's job
            "nimeuza 3 rice kwa 120",
            "sold rice at 120",
        ] {
            assert_eq!(sale(text), None, "{text}");
        }
    }

    #[test]
    fn small_talk_never_reaches_a_model() {
        for t in [
            "ok",
            "OK!",
            "Thanks",
            "asante sana",
            "👍",
            "🙏🙏",
            "Good morning",
        ] {
            assert!(is_small_talk(t), "{t}");
        }
        for t in [
            "sold 3 rice at 120",
            "ok sold 3 rice",
            "how much rice is left?",
            "",
            "2",
        ] {
            assert!(!is_small_talk(t), "{t}");
        }
    }
}
