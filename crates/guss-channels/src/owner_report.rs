//! The owner's money report (docs/HANDOFF-2026-12-24-GUSS-PACKS.md §5):
//! profit, what's owed both ways, what to buy now, what to plan to spend and
//! where not to spend, appended to the usual report for owners and managers
//! when Friday is linked. Every number comes from Friday; the advice is fixed
//! rules that name the number behind them. Sections Friday can't answer (no
//! Accounting, no access) are left out.

use chrono::NaiveDate;
use serde_json::Value;

use crate::friday::FridayClient;
use crate::journal_texts::pick;
use crate::properties::money;

/// "how are we doing", "habari ya biashara" (this week), "report month",
/// "ripoti ya leo": the report, asked in fixed words, so no model call.
pub fn asked(text: &str) -> Option<guss_core::store::TimeWindow> {
    use guss_core::store::TimeWindow;
    let t: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    const HOW: &[&str] = &[
        "how are we doing",
        "how is the business doing",
        "hows the business",
        "how is business",
        "habari ya biashara",
        "biashara inaendaje",
        "bagaimana usaha kita",
    ];
    if HOW.contains(&t.as_str()) {
        return Some(TimeWindow::Week);
    }
    let rest = ["report ", "ripoti ya ", "ripoti ", "laporan "]
        .iter()
        .find_map(|p| t.strip_prefix(p))?;
    TimeWindow::parse(rest.strip_prefix("this ").unwrap_or(rest))
}

/// Friday's P&L for a span, split the way the report says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pnl {
    pub sales: i64,
    /// Account 5000, Cost of Goods Sold.
    pub cost_of_goods: i64,
    /// Every other expense.
    pub expenses: i64,
}

impl Pnl {
    pub fn from_friday(v: &Value) -> Option<Self> {
        let sales = v["total_income_cents"].as_i64()?;
        let total = v["total_expenses_cents"].as_i64()?;
        let cost_of_goods = v["expenses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["code"] == "5000")
            .filter_map(|l| l["amount_cents"].as_i64())
            .sum();
        Some(Self {
            sales,
            cost_of_goods,
            expenses: total - cost_of_goods,
        })
    }
    pub fn net(&self) -> i64 {
        self.sales - self.cost_of_goods - self.expenses
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Facts {
    pub currency: String,
    pub pnl: Option<Pnl>,
    /// The same-length span just before, for "+12% on the period before".
    pub previous: Option<Pnl>,
    /// The last 28 days: what comes in and goes out on a usual day.
    pub last_28: Option<Pnl>,
    /// (total owed to the business, customers owing, names over 30 days late).
    pub owed_to_you: Option<(i64, usize, Vec<String>)>,
    pub owe_suppliers: Option<i64>,
    /// (product, purchase units, estimated cost).
    pub buy_now: Vec<(String, i64, i64)>,
    /// Stock to buy over 1, 7 and 30 days (Friday `restock/plan`).
    pub stock_plan: Option<[i64; 3]>,
    /// (product, why, money sitting in it).
    pub overstock: Vec<(String, String, i64)>,
}

/// Owed to the business, from `GET /invoicing/reports/ar-aging`, in `currency`.
pub fn owed(ar: &Value, currency: &str) -> Option<(i64, usize, Vec<String>)> {
    let total = ar["totals"]
        .as_array()?
        .iter()
        .find(|t| {
            t["currency"]
                .as_str()
                .is_some_and(|c| c.eq_ignore_ascii_case(currency))
        })
        .and_then(|t| t["total_cents"].as_i64())
        .unwrap_or(0);
    let rows: Vec<&Value> = ar["rows"]
        .as_array()?
        .iter()
        .filter(|r| {
            r["currency"]
                .as_str()
                .is_some_and(|c| c.eq_ignore_ascii_case(currency))
        })
        .collect();
    let late = rows
        .iter()
        .filter(|r| {
            ["days_31_60_cents", "days_61_90_cents", "days_over_90_cents"]
                .iter()
                .any(|k| r[*k].as_i64().unwrap_or(0) > 0)
        })
        .filter_map(|r| r["customer_name"].as_str().map(str::to_string))
        .collect();
    Some((total, rows.len(), late))
}

/// Owed to suppliers: goods received on purchase orders not yet paid.
pub fn owe_suppliers(pos: &Value) -> Option<i64> {
    Some(
        pos.as_array()?
            .iter()
            .filter(|p| p["status"] == "received" && p["paid_at"].is_null())
            .map(|p| {
                p["total_due_cents"]
                    .as_i64()
                    .filter(|d| *d > 0)
                    .or_else(|| p["total_cost_cents"].as_i64())
                    .unwrap_or(0)
            })
            .sum(),
    )
}

fn num(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0.0)
}

/// The restock rows flagged "now", each costed at the product's cost.
pub fn buy_now(restock: &Value, products: &Value) -> Vec<(String, i64, i64)> {
    let cost = |id: &Value| {
        products
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["id"] == *id)
            .and_then(|p| p["cost_cents"].as_i64())
            .unwrap_or(0)
    };
    restock
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["flag"] == "now")
        .map(|r| {
            let c = (num(&r["order_qty"]) * cost(&r["product_id"]) as f64).ceil() as i64;
            (
                r["name"].as_str().unwrap_or("?").to_string(),
                r["order_units"].as_i64().unwrap_or(1),
                c,
            )
        })
        .collect()
}

pub fn overstock(plan: &Value) -> Vec<(String, String, i64)> {
    plan["overstock"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            (
                o["name"].as_str().unwrap_or("?").to_string(),
                o["why"].as_str().unwrap_or("").to_string(),
                o["value_cents"].as_i64().unwrap_or(0),
            )
        })
        .collect()
}

fn pct(now: i64, before: i64) -> Option<i64> {
    (before != 0).then(|| ((now - before) as f64 * 100.0 / before.abs() as f64).round() as i64)
}

/// The section, phone-sized, in the order an owner asks. Empty when Friday
/// gave nothing to say.
pub fn render(f: &Facts, language: &str) -> String {
    let m = |c: i64| money(c, &f.currency);
    let mut out = Vec::new();
    if let Some(p) = f.pnl {
        let net = p.net();
        let mut head = format!(
            "{} {} {} {}",
            pick(language, "Profit:", "Laba:", "Faida:"),
            m(net),
            pick(language, "on sales of", "dari penjualan", "kwa mauzo ya"),
            m(p.sales)
        );
        if let Some(change) = f.previous.and_then(|b| pct(net, b.net())) {
            head.push_str(&format!(
                " ({change:+}% {})",
                pick(
                    language,
                    "on the period before",
                    "dari periode sebelumnya",
                    "ukilinganisha na kipindi kilichopita"
                )
            ));
        }
        out.push(head);
        let margin = if p.sales > 0 { net * 100 / p.sales } else { 0 };
        out.push(format!(
            "  {} {} - {} {} = {} {}; - {} {} = {} ({margin}%)",
            pick(language, "sales", "penjualan", "mauzo"),
            m(p.sales),
            pick(
                language,
                "cost of goods",
                "harga pokok",
                "gharama ya bidhaa"
            ),
            m(p.cost_of_goods),
            m(p.sales - p.cost_of_goods),
            pick(language, "gross", "kotor", "jumla"),
            pick(language, "expenses", "biaya", "matumizi"),
            m(p.expenses),
            m(net),
        ));
    }
    let mut owed = Vec::new();
    if let Some((total, n, late)) = &f.owed_to_you
        && *total > 0
    {
        let mut s = format!(
            "{} {} ({n})",
            pick(language, "Owed to you", "Piutang", "Unadai"),
            m(*total)
        );
        if !late.is_empty() {
            s.push_str(&format!(
                ", {} {}",
                pick(
                    language,
                    "over 30 days:",
                    "lewat 30 hari:",
                    "zaidi ya siku 30:"
                ),
                late.join(", ")
            ));
        }
        owed.push(s);
    }
    if let Some(s) = f.owe_suppliers.filter(|s| *s > 0) {
        owed.push(format!(
            "{} {}",
            pick(
                language,
                "You owe suppliers",
                "Utang ke pemasok",
                "Unadaiwa na wasambazaji"
            ),
            m(s)
        ));
    }
    if !owed.is_empty() {
        out.push(owed.join(" · "));
    }
    if !f.buy_now.is_empty() {
        let names: Vec<String> = f
            .buy_now
            .iter()
            .take(6)
            .map(|(n, u, _)| format!("{n} ({u})"))
            .collect();
        let cost: i64 = f.buy_now.iter().map(|b| b.2).sum();
        out.push(format!(
            "{} {} ≈ {}",
            pick(language, "Buy now:", "Beli sekarang:", "Nunua sasa:"),
            names.join(", "),
            m(cost)
        ));
    }
    if let Some(stock) = f.stock_plan {
        let daily_out = f.last_28.map_or(0, |p| p.expenses / 28);
        let plan = |i: usize, days: i64| stock[i] + daily_out * days;
        let mut s = format!(
            "{} {} ≈ {} · {} ≈ {} · {} ≈ {}",
            pick(
                language,
                "Plan to spend:",
                "Rencana belanja:",
                "Panga kutumia:"
            ),
            pick(language, "tomorrow", "besok", "kesho"),
            m(plan(0, 1)),
            pick(language, "this week", "minggu ini", "wiki hii"),
            m(plan(1, 7)),
            pick(language, "this month", "bulan ini", "mwezi huu"),
            m(plan(2, 30)),
        );
        if let Some(p) = f.last_28.filter(|p| p.sales > 0) {
            let daily_in = p.sales / 28;
            s.push_str(&format!(
                " ({} ≈ {}/{})",
                pick(language, "you take in", "pemasukan", "unapata"),
                m(daily_in),
                pick(language, "day", "hari", "siku")
            ));
            let short = plan(2, 30) - daily_in * 30;
            if short > 0 {
                s.push_str(&format!(
                    "\n  {} ≈ {}; {}",
                    pick(
                        language,
                        "This month you'll be short by",
                        "Bulan ini kurang",
                        "Mwezi huu utapungukiwa na"
                    ),
                    m(short),
                    pick(
                        language,
                        "buy the 'now' items first.",
                        "beli yang 'sekarang' dulu.",
                        "nunua za 'sasa' kwanza."
                    )
                ));
            }
        }
        out.push(s);
    }
    if !f.overstock.is_empty() {
        let why = |w: &str| match w {
            "not_selling" => pick(language, "not selling", "tidak laku", "haiuziki"),
            "spoils" => pick(
                language,
                "will spoil first",
                "keburu rusak",
                "itaharibika kwanza",
            ),
            _ => pick(
                language,
                "45+ days of stock",
                "stok 45+ hari",
                "stoki ya siku 45+",
            ),
        };
        let items: Vec<String> = f
            .overstock
            .iter()
            .take(5)
            .map(|(n, w, v)| {
                format!(
                    "{n} ({}, {} {})",
                    why(w),
                    m(*v),
                    pick(language, "in stock", "di stok", "kwenye stoki")
                )
            })
            .collect();
        out.push(format!(
            "{} {}",
            pick(
                language,
                "Don't spend on:",
                "Jangan belanja:",
                "Usitumie kwa:"
            ),
            items.join(", ")
        ));
    }
    if out.is_empty() {
        return String::new();
    }
    format!(
        "\n\n{}\n{}",
        pick(language, "Money", "Keuangan", "Pesa"),
        out.join("\n")
    )
}

/// Reads everything at once; any part Friday refuses is left out.
/// `first..=last` is the report's window in the business's calendar.
pub async fn read(
    friday: &FridayClient,
    token: &str,
    currency: &str,
    first: NaiveDate,
    last: NaiveDate,
    today: NaiveDate,
) -> Facts {
    let span = (last - first).num_days() + 1;
    let prev_last = first - chrono::Days::new(1);
    let prev_first = first - chrono::Days::new(span as u64);
    let pnl_path = |a: NaiveDate, b: NaiveDate| {
        format!("/api/accounting/reports/profit-and-loss?start_date={a}&end_date={b}")
    };
    let get = |path: String| async move { friday.get(token, &path).await.ok() };
    let (pnl, previous, last_28, ar, pos, restock, products, p1, p7, p30) = tokio::join!(
        get(pnl_path(first, last)),
        get(pnl_path(prev_first, prev_last)),
        get(pnl_path(today - chrono::Days::new(27), today)),
        get("/api/invoicing/reports/ar-aging".into()),
        get("/api/inventory/purchase_orders".into()),
        get("/api/inventory/restock".into()),
        get("/api/inventory/products".into()),
        get("/api/inventory/restock/plan?days=1".into()),
        get("/api/inventory/restock/plan?days=7".into()),
        get("/api/inventory/restock/plan?days=30".into()),
    );
    let total = |p: &Option<Value>| p.as_ref().and_then(|v| v["total_cents"].as_i64());
    Facts {
        currency: currency.to_string(),
        pnl: pnl.as_ref().and_then(Pnl::from_friday),
        previous: previous.as_ref().and_then(Pnl::from_friday),
        last_28: last_28.as_ref().and_then(Pnl::from_friday),
        owed_to_you: ar.as_ref().and_then(|a| owed(a, currency)),
        owe_suppliers: pos.as_ref().and_then(owe_suppliers),
        buy_now: match (&restock, &products) {
            (Some(r), Some(p)) => buy_now(r, p),
            _ => Vec::new(),
        },
        stock_plan: match (total(&p1), total(&p7), total(&p30)) {
            (Some(a), Some(b), Some(c)) => Some([a, b, c]),
            _ => None,
        },
        overstock: p30.as_ref().map(overstock).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asked_in_fixed_words() {
        use guss_core::store::TimeWindow;
        assert_eq!(asked("How are we doing?"), Some(TimeWindow::Week));
        assert_eq!(asked("habari ya biashara"), Some(TimeWindow::Week));
        assert_eq!(asked("report this month"), Some(TimeWindow::Month));
        assert_eq!(asked("ripoti ya leo"), Some(TimeWindow::Day));
        assert_eq!(asked("report last week"), Some(TimeWindow::LastWeek));
        for q in [
            "report 3 broken bottles",
            "sold 2 rice",
            "how many rice left",
        ] {
            assert_eq!(asked(q), None, "{q}");
        }
    }

    fn pnl(sales: i64, cogs: i64, other: i64) -> Value {
        json!({"total_income_cents": sales, "total_expenses_cents": cogs + other,
               "expenses": [{"code": "5000", "amount_cents": cogs}, {"code": "6100", "amount_cents": other}]})
    }

    #[test]
    fn reads_friday_answers() {
        let p = Pnl::from_friday(&pnl(9_600_000, 6_200_000, 1_560_000)).unwrap();
        assert_eq!(p.net(), 1_840_000);
        let ar = json!({"totals": [{"currency": "KES", "total_cents": 761_000}], "rows": [
            {"customer_name": "Pwani Builders", "currency": "KES", "days_31_60_cents": 500_000, "total_cents": 500_000},
            {"customer_name": "Amina", "currency": "KES", "current_cents": 261_000, "total_cents": 261_000},
            {"customer_name": "Dollar Co", "currency": "USD", "days_over_90_cents": 100}
        ]});
        assert_eq!(
            owed(&ar, "KES"),
            Some((761_000, 2, vec!["Pwani Builders".into()]))
        );
        let pos = json!([
            {"status": "received", "paid_at": null, "total_due_cents": 1_000_000, "total_cost_cents": 900_000},
            {"status": "received", "paid_at": null, "total_due_cents": 0, "total_cost_cents": 230_000},
            {"status": "received", "paid_at": "2026-12-01T00:00:00Z", "total_due_cents": 5},
            {"status": "draft", "paid_at": null, "total_due_cents": 7}
        ]);
        assert_eq!(owe_suppliers(&pos), Some(1_230_000));
        let restock = json!([
            {"product_id": "oil", "name": "Cooking oil", "flag": "now", "order_qty": "2.000", "order_units": 2},
            {"product_id": "milk", "name": "Milk", "flag": "soon", "order_qty": 30, "order_units": 30}
        ]);
        let products =
            json!([{"id": "oil", "cost_cents": 25_000}, {"id": "milk", "cost_cents": 6_000}]);
        assert_eq!(
            buy_now(&restock, &products),
            vec![("Cooking oil".into(), 2, 50_000)]
        );
    }

    #[test]
    fn renders_the_owners_questions_in_order() {
        let f = Facts {
            currency: "KES".into(),
            pnl: Pnl::from_friday(&pnl(9_600_000, 6_200_000, 1_560_000)),
            previous: Pnl::from_friday(&pnl(8_000_000, 5_000_000, 1_357_143)),
            // 28 days: KES 5,000 in a day, KES 280 out a day besides stock.
            last_28: Pnl::from_friday(&pnl(14_000_000, 9_000_000, 784_000)),
            owed_to_you: Some((761_000, 2, vec!["Pwani Builders".into()])),
            owe_suppliers: Some(1_230_000),
            buy_now: vec![("Cooking oil".into(), 2, 50_000)],
            stock_plan: Some([700_000, 4_000_000, 16_000_000]),
            overstock: vec![("Candles".into(), "not_selling".into(), 150_000)],
        };
        assert_eq!(
            render(&f, "en"),
            "\n\nMoney\n\
             Profit: KES 18,400 on sales of KES 96,000 (+12% on the period before)\n  \
             sales KES 96,000 - cost of goods KES 62,000 = KES 34,000 gross; - expenses KES 15,600 = KES 18,400 (19%)\n\
             Owed to you KES 7,610 (2), over 30 days: Pwani Builders · You owe suppliers KES 12,300\n\
             Buy now: Cooking oil (2) ≈ KES 500\n\
             Plan to spend: tomorrow ≈ KES 7,280 · this week ≈ KES 41,960 · this month ≈ KES 168,400 (you take in ≈ KES 5,000/day)\n  \
             This month you'll be short by ≈ KES 18,400; buy the 'now' items first.\n\
             Don't spend on: Candles (not selling, KES 1,500 in stock)"
        );
        assert_eq!(
            render(
                &Facts {
                    currency: "KES".into(),
                    ..Facts::default()
                },
                "en"
            ),
            ""
        );
    }
}
