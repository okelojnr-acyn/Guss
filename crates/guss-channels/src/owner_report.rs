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
    /// Expenses by account this window, biggest first, with how many times
    /// its usual it is when over USUAL_TIMES.
    pub spent: Vec<(String, i64, Option<f64>)>,
    /// (thrown away, found missing by counts) over the window.
    pub waste: Option<(i64, i64)>,
    /// Regular bills recorded in Guss, per month (rent, salaries).
    pub regular_monthly: i64,
    /// Each regular bill with when it was last paid, for exact due dates.
    pub bills: Vec<Bill>,
    /// The business's today, for those dates.
    pub today: Option<NaiveDate>,
    /// Each store's window, when there are two or more.
    pub stores: Vec<Store>,
}

/// A regular bill (a recurring expense recorded in Guss): it falls due one
/// interval after it was last paid.
#[derive(Debug, Clone, PartialEq)]
pub struct Bill {
    pub label: String,
    pub amount: i64,
    pub every: guss_core::domain::RecurrenceInterval,
    pub last_paid: NaiveDate,
}

impl Bill {
    fn after(&self, d: NaiveDate) -> NaiveDate {
        use guss_core::domain::RecurrenceInterval::*;
        match self.every {
            Daily => d + chrono::Days::new(1),
            Weekly => d + chrono::Days::new(7),
            // The 31st falls on the month's last day (chrono clamps).
            Monthly => d.checked_add_months(chrono::Months::new(1)).unwrap_or(d),
        }
    }

    /// Each due date in [today, today + days); one already past counts today.
    pub fn due(&self, today: NaiveDate, days: i64) -> Vec<NaiveDate> {
        let end = today + chrono::Days::new(days.max(0) as u64);
        let mut next = self.after(self.last_paid);
        let mut out = Vec::new();
        if next < today {
            out.push(today); // overdue: owed now, once
            while next < today {
                next = self.after(next);
            }
            if next == today {
                next = self.after(next);
            }
        }
        while next < end && out.len() < 400 {
            out.push(next);
            next = self.after(next);
        }
        out
    }
}

/// What the regular bills will take over [today, today + days).
pub fn bills_due(bills: &[Bill], today: NaiveDate, days: i64) -> i64 {
    bills
        .iter()
        .map(|b| b.amount * b.due(today, days).len() as i64)
        .sum()
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Store {
    pub name: String,
    pub sales: i64,
    pub previous_sales: i64,
    pub net: i64,
    /// Waste + what counts found missing.
    pub loss: i64,
}

/// A category is "up" at more than this many times its usual.
const USUAL_TIMES: f64 = 1.5;
/// Sales down more than this % on the period before: the store is behind.
const BEHIND_PCT: i64 = -15;

fn expense_lines(v: &Value) -> Vec<(String, String, i64)> {
    v["expenses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["code"] != "5000")
        .map(|l| {
            (
                l["code"].as_str().unwrap_or("").to_string(),
                l["name"].as_str().unwrap_or("?").to_string(),
                l["amount_cents"].as_i64().unwrap_or(0),
            )
        })
        .filter(|l| l.2 > 0)
        .collect()
}

/// Expense accounts this window against their usual (the 28 days before the
/// window, scaled to its length). Cost of goods (5000) isn't spending.
pub fn spent(
    window: &Value,
    base_28: Option<&Value>,
    days: i64,
) -> Vec<(String, i64, Option<f64>)> {
    let now = expense_lines(window);
    let base = base_28.map(expense_lines).unwrap_or_default();
    let total: i64 = now.iter().map(|l| l.2).sum();
    let mut out: Vec<(String, i64, Option<f64>)> = now
        .into_iter()
        .map(|(code, name, amount)| {
            let usual = base
                .iter()
                .find(|b| b.0 == code)
                .map(|b| b.2 as f64 / 28.0 * days as f64);
            // Small lines (under 5% of the spending) never flag: noise, not news.
            let times = usual
                .filter(|u| *u > 0.0 && amount * 20 >= total)
                .map(|u| amount as f64 / u)
                .filter(|t| *t > USUAL_TIMES);
            (name, amount, times)
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Each named store's sales and net now and before, with its stock losses.
/// Entries with no store (Guss, manual) aren't a store. Empty under two stores.
pub fn stores(
    locations: &Value,
    now: &Value,
    before: Option<&Value>,
    variance: Option<&Value>,
) -> Vec<Store> {
    let row = |v: Option<&Value>, id: &str, key: &str| -> i64 {
        v.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|r| r["location_id"] == id)
            .and_then(|r| r[key].as_i64())
            .unwrap_or(0)
    };
    let lost = variance.map(|v| &v["by_location"]);
    let out: Vec<Store> = locations
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["kind"] == "store" || l["kind"].is_null())
        .filter_map(|l| {
            let id = l["id"].as_str()?;
            Some(Store {
                name: l["name"].as_str().unwrap_or("?").to_string(),
                sales: row(Some(now), id, "income_cents"),
                previous_sales: row(before, id, "income_cents"),
                net: row(Some(now), id, "net_income_cents"),
                loss: row(lost, id, "wasted_value_cents")
                    + (-row(lost, id, "gap_value_cents")).max(0),
            })
        })
        .collect();
    if out.len() < 2 { Vec::new() } else { out }
}

/// Why store `i` is behind: (sales change when down more than 15% on the
/// period before, stock losses the highest and over 1.5x the others' average).
pub fn behind(stores: &[Store], i: usize) -> (Option<i64>, bool) {
    let s = &stores[i];
    let down = pct(s.sales, s.previous_sales).filter(|p| *p < BEHIND_PCT);
    let others: Vec<i64> = stores
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, o)| o.loss)
        .collect();
    let avg = others.iter().sum::<i64>() as f64 / others.len().max(1) as f64;
    let lossy =
        s.loss > 0 && others.iter().all(|o| *o <= s.loss) && s.loss as f64 > avg * USUAL_TIMES;
    (down, lossy)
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
    if !f.spent.is_empty() {
        let total: i64 = f.spent.iter().map(|x| x.1).sum();
        let mut parts: Vec<String> = f
            .spent
            .iter()
            .take(3)
            .map(|(n, a, t)| match t {
                Some(t) => format!(
                    "{n} {} ({}x {})",
                    m(*a),
                    (t * 10.0).round() / 10.0,
                    pick(language, "your usual", "biasanya", "ya kawaida")
                ),
                None => format!("{n} {}", m(*a)),
            })
            .collect();
        let rest: i64 = f.spent.iter().skip(3).map(|x| x.1).sum();
        if rest > 0 {
            parts.push(format!(
                "{} {}",
                pick(language, "other", "lainnya", "mengineyo"),
                m(rest)
            ));
        }
        out.push(format!(
            "{} {}: {}",
            pick(language, "Spent", "Belanja", "Ulitumia"),
            m(total),
            parts.join(" · ")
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
        // With the bills' dates: each bill on its day, plus the rest of a usual
        // day (Guss's bills reach Friday's books, so the usual day holds their
        // share once). Without dates: the larger of the two, never both.
        let running = |days: i64| match f.today.filter(|_| !f.bills.is_empty()) {
            Some(today) => {
                let other = (daily_out - f.regular_monthly / 30).max(0);
                bills_due(&f.bills, today, days) + other * days
            }
            None => (daily_out * days).max(f.regular_monthly * days / 30),
        };
        let plan = |i: usize, days: i64| stock[i] + running(days);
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
    if let Some(today) = f.today {
        let mut due: Vec<(NaiveDate, &Bill)> = f
            .bills
            .iter()
            .filter_map(|b| b.due(today, 30).first().map(|d| (*d, b)))
            .collect();
        due.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.label.cmp(&b.1.label)));
        if !due.is_empty() {
            let items: Vec<String> = due
                .iter()
                .take(6)
                .map(|(d, b)| {
                    let when = if *d == today {
                        pick(language, "today", "hari ini", "leo").to_string()
                    } else {
                        d.format("%-d %b").to_string()
                    };
                    format!("{} {} ({when})", b.label, m(b.amount))
                })
                .collect();
            out.push(format!(
                "{} {}",
                pick(
                    language,
                    "Bills due:",
                    "Tagihan jatuh tempo:",
                    "Bili zinazodaiwa:"
                ),
                items.join(", ")
            ));
        }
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
    let mut careful: Vec<String> = f
        .spent
        .iter()
        .filter_map(|(n, _, t)| {
            t.map(|t| {
                format!(
                    "{n} {} {}x, {}",
                    pick(language, "is up", "naik", "imepanda"),
                    (t * 10.0).round() / 10.0,
                    pick(language, "check it", "periksa", "iangalie")
                )
            })
        })
        .collect();
    if let Some((wasted, missing)) = f.waste {
        let sales = f.pnl.map_or(0, |p| p.sales);
        // Worth a line at over 1% of sales (any loss when sales are unknown).
        if wasted + missing > 0 && (sales == 0 || (wasted + missing) * 100 > sales) {
            careful.push(format!(
                "{} {} + {} {}, {}",
                pick(language, "waste", "terbuang", "zilizoharibika"),
                m(wasted),
                pick(
                    language,
                    "counts short",
                    "hitungan kurang",
                    "upungufu wa hesabu"
                ),
                m(missing),
                pick(
                    language,
                    "check Inventory, Variance",
                    "periksa Inventaris, Selisih",
                    "angalia Bidhaa, Tofauti"
                )
            ));
        }
    }
    if !careful.is_empty() {
        out.push(format!(
            "{} {}",
            pick(language, "Watch:", "Perhatikan:", "Angalia:"),
            careful.join(" · ")
        ));
    }
    for (i, st) in f.stores.iter().enumerate() {
        let change = pct(st.sales, st.previous_sales)
            .map(|p| format!(" ({p:+}%)"))
            .unwrap_or_default();
        out.push(format!(
            "{}: {} {}{change} · {} {}",
            st.name,
            pick(language, "sales", "penjualan", "mauzo"),
            m(st.sales),
            pick(language, "profit", "laba", "faida"),
            m(st.net)
        ));
        let (down, lossy) = behind(&f.stores, i);
        let mut why = Vec::new();
        if let Some(p) = down {
            why.push(format!(
                "{} {p}% {}",
                pick(language, "sales", "penjualan", "mauzo"),
                pick(
                    language,
                    "on the period before",
                    "dari periode sebelumnya",
                    "ukilinganisha na kipindi kilichopita"
                )
            ));
        }
        if lossy {
            why.push(format!(
                "{} {}",
                pick(language, "stock lost", "stok hilang", "stoki iliyopotea"),
                m(st.loss)
            ));
        }
        if !why.is_empty() {
            out.push(format!(
                "  {} {}: {}",
                st.name,
                pick(language, "is behind", "tertinggal", "iko nyuma"),
                why.join(", ")
            ));
        }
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

/// The model may phrase the Money section in two sentences; it never adds
/// a figure. This asks it, in the business's language.
pub fn summary_request(section: &str, language: &str) -> guss_llm::JsonCompletionRequest {
    let lang = match language.get(..2).unwrap_or("en") {
        "sw" => "Swahili",
        "id" => "Indonesian",
        _ => "English",
    };
    guss_llm::JsonCompletionRequest {
        system_prompt: format!(
            "You help a small business owner read their money report. Write at most two short \
             sentences in {lang}: what matters most this period and what to do first. Use only \
             numbers that appear in the report, written exactly as they appear there; never \
             calculate, round or invent one. No greeting, no headings, no links."
        ),
        user_prompt: section.trim().to_string(),
        schema_name: "report_summary".into(),
        json_schema: serde_json::json!({
            "type": "object",
            "properties": {"summary": {"type": "string"}},
            "required": ["summary"],
            "additionalProperties": false
        }),
        temperature: 0.2,
    }
}

/// Numbers as written ("12,000" and "12000" are the same; "2.2", "-18").
fn numbers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let joins = (*c == ',' || *c == '.')
            && !cur.is_empty()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() || (*c == '.' && joins) {
            cur.push(*c);
        } else if *c == ',' && joins {
            // a thousands comma: part of the number, not its digits
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The model's summary when it is safe to show: short, no links, and every
/// number in it is one the section already says. Anything else is dropped
/// and the report goes out without it.
pub fn checked(summary: &str, section: &str) -> Option<String> {
    let s = summary.trim();
    if s.is_empty() || s.chars().count() > 320 || s.contains("http") || s.contains("www.") {
        return None;
    }
    let known = numbers(section);
    numbers(s)
        .iter()
        .all(|n| known.contains(n))
        .then(|| s.to_string())
}

/// The section with the summary under its heading.
pub fn with_summary(section: &str, summary: &str) -> String {
    let body = section.trim_start_matches('\n');
    match body.split_once('\n') {
        Some((head, rest)) => format!("\n\n{head}\n{summary}\n{rest}"),
        None => section.to_string(),
    }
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
    let by_store = |a: NaiveDate, b: NaiveDate| {
        format!("/api/accounting/reports/by-location?start_date={a}&end_date={b}")
    };
    let base_last = first - chrono::Days::new(1);
    let (pnl, previous, last_28, base_28, stores_now, stores_before, locations, variance) = tokio::join!(
        get(pnl_path(first, last)),
        get(pnl_path(prev_first, prev_last)),
        get(pnl_path(today - chrono::Days::new(27), today)),
        get(pnl_path(base_last - chrono::Days::new(27), base_last)),
        get(by_store(first, last)),
        get(by_store(prev_first, prev_last)),
        get("/orgs/locations".into()),
        get(format!(
            "/api/inventory/variance?days={}",
            span.clamp(1, 90)
        )),
    );
    let (ar, pos, restock, products, p1, p7, p30) = tokio::join!(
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
        spent: pnl
            .as_ref()
            .map(|w| spent(w, base_28.as_ref(), span))
            .unwrap_or_default(),
        waste: variance.as_ref().and_then(|v| {
            Some((
                v["wasted_value_cents"].as_i64()?,
                (-v["gap_value_cents"].as_i64()?).max(0),
            ))
        }),
        regular_monthly: 0,
        bills: Vec::new(),
        today: None,
        stores: match (&locations, &stores_now) {
            (Some(l), Some(n)) => stores(l, n, stores_before.as_ref(), variance.as_ref()),
            _ => Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_summary_shows_only_with_the_reports_own_numbers() {
        let section = "\n\nMoney\nProfit: KES 18,400 on sales of KES 96,000 (+12% on the period before)\n\
                       Transport is up 2.2x, check it";
        let ok = "Profit is KES 18,400, up 12%; transport is 2.2x your usual, so check it first.";
        assert_eq!(checked(ok, section).as_deref(), Some(ok));
        // "18400" without the comma is the same number.
        assert!(checked("You made KES 18400.", section).is_some());
        // A figure the report doesn't say: dropped, whatever else is right.
        assert_eq!(
            checked("Profit is KES 18,400, about 19% of sales.", section),
            None
        );
        assert_eq!(checked("Profit is KES 18,500.", section), None);
        assert_eq!(checked("See https://example.com", section), None);
        assert_eq!(checked("", section), None);
        assert_eq!(checked(&"Sell more. ".repeat(40), section), None);
        assert_eq!(
            with_summary(section, ok),
            format!(
                "\n\nMoney\n{ok}\nProfit: KES 18,400 on sales of KES 96,000 (+12% on the period before)\nTransport is up 2.2x, check it"
            )
        );
    }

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

    #[test]
    fn spending_flags_a_category_over_its_usual() {
        // This week (7 days): transport 3,100 against a usual 1,400 a week (5,600 in 28 days).
        let week = json!({"expenses": [
            {"code": "5000", "name": "Cost of Goods Sold", "amount_cents": 9_000_000},
            {"code": "6100", "name": "Rent", "amount_cents": 1_200_000},
            {"code": "6300", "name": "Transport", "amount_cents": 310_000},
            {"code": "6900", "name": "Snacks", "amount_cents": 20_000}
        ]});
        let base = json!({"expenses": [
            {"code": "6100", "name": "Rent", "amount_cents": 4_800_000},
            {"code": "6300", "name": "Transport", "amount_cents": 560_000},
            {"code": "6900", "name": "Snacks", "amount_cents": 1_000}
        ]});
        let got = spent(&week, Some(&base), 7);
        assert_eq!(got[0], ("Rent".to_string(), 1_200_000, None));
        assert_eq!(got[1].0, "Transport");
        assert!((got[1].2.unwrap() - 2.214).abs() < 0.01);
        // Snacks went 80x but are under 5% of the spending: not news.
        assert_eq!(got[2], ("Snacks".to_string(), 20_000, None));
        assert!(
            spent(&week, None, 7).iter().all(|x| x.2.is_none()),
            "no history, no flags"
        );
    }

    #[test]
    fn stores_and_who_is_behind() {
        let locations = json!([
            {"id": "a", "name": "Bamburi", "kind": "store"},
            {"id": "b", "name": "Nyali", "kind": "store"},
            {"id": "w", "name": "Back store", "kind": "warehouse"}
        ]);
        let now = json!([
            {"location_id": "a", "income_cents": 8_200_000, "net_income_cents": 900_000},
            {"location_id": "b", "income_cents": 10_000_000, "net_income_cents": 1_500_000},
            {"location_id": null, "income_cents": 50_000, "net_income_cents": 50_000}
        ]);
        let before = json!([
            {"location_id": "a", "income_cents": 10_000_000},
            {"location_id": "b", "income_cents": 9_500_000}
        ]);
        let variance = json!({"by_location": [
            {"location_id": "a", "wasted_value_cents": 150_000, "gap_value_cents": -60_000},
            {"location_id": "b", "wasted_value_cents": 20_000, "gap_value_cents": 5_000}
        ]});
        let st = stores(&locations, &now, Some(&before), Some(&variance));
        assert_eq!(
            st.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["Bamburi", "Nyali"]
        );
        assert_eq!((st[0].loss, st[1].loss), (210_000, 20_000));
        assert_eq!(behind(&st, 0), (Some(-18), true));
        assert_eq!(behind(&st, 1), (None, false));
        assert!(
            stores(&json!([locations[0]]), &now, None, None).is_empty(),
            "one store: nothing to compare"
        );

        let f = Facts {
            currency: "KES".into(),
            stores: st,
            waste: Some((170_000, 60_000)),
            ..Facts::default()
        };
        assert_eq!(
            render(&f, "en"),
            "\n\nMoney\n\
             Watch: waste KES 1,700 + counts short KES 600, check Inventory, Variance\n\
             Bamburi: sales KES 82,000 (-18%) · profit KES 9,000\n  \
             Bamburi is behind: sales -18% on the period before, stock lost KES 2,100\n\
             Nyali: sales KES 100,000 (+5%) · profit KES 15,000"
        );
    }

    #[test]
    fn bills_fall_due_one_interval_after_they_were_paid() {
        use guss_core::domain::RecurrenceInterval::*;
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let rent = Bill {
            label: "Rent".into(),
            amount: 1_200_000,
            every: Monthly,
            last_paid: d("2026-12-01"),
        };
        assert_eq!(rent.due(d("2026-12-24"), 1), Vec::<NaiveDate>::new());
        assert_eq!(rent.due(d("2026-12-24"), 30), [d("2027-01-01")]);
        assert_eq!(
            rent.due(d("2027-01-01"), 1),
            [d("2027-01-01")],
            "rent day itself"
        );
        // Not paid since October: owed today, then next due on 1 Jan.
        let late = Bill {
            last_paid: d("2026-10-01"),
            ..rent.clone()
        };
        assert_eq!(
            late.due(d("2026-12-24"), 30),
            [d("2026-12-24"), d("2027-01-01")]
        );
        let jan31 = Bill {
            last_paid: d("2027-01-31"),
            ..rent.clone()
        };
        assert_eq!(
            jan31.due(d("2027-02-01"), 30),
            [d("2027-02-28")],
            "the month's last day"
        );
        let wages = Bill {
            label: "Wages".into(),
            amount: 300_000,
            every: Weekly,
            last_paid: d("2026-12-19"),
        };
        assert_eq!(wages.due(d("2026-12-24"), 7), [d("2026-12-26")]);
        assert_eq!(
            bills_due(&[rent, wages], d("2026-12-24"), 30),
            1_200_000 + 4 * 300_000
        );
    }

    #[test]
    fn rent_day_counts_the_rent_tomorrow() {
        use guss_core::domain::RecurrenceInterval::Monthly;
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let f = Facts {
            currency: "KES".into(),
            stock_plan: Some([0, 0, 0]),
            // A usual day: KES 500 out, KES 400 of it the rent's share.
            last_28: Some(Pnl {
                sales: 0,
                cost_of_goods: 0,
                expenses: 1_400_000,
            }),
            regular_monthly: 1_200_000,
            bills: vec![Bill {
                label: "Rent".into(),
                amount: 1_200_000,
                every: Monthly,
                last_paid: d("2026-12-01"),
            }],
            today: Some(d("2026-12-31")),
            ..Facts::default()
        };
        // Tomorrow: 100 other + nothing due (rent is 1 Jan, tomorrow is today+1 excluded).
        assert_eq!(
            render(&f, "en"),
            "\n\nMoney\nPlan to spend: tomorrow ≈ KES 100 · this week ≈ KES 12,700 · this month ≈ KES 15,000\n\
             Bills due: Rent KES 12,000 (1 Jan)"
        );
    }

    #[test]
    fn regular_bills_cover_the_plan_once() {
        let f = Facts {
            currency: "KES".into(),
            stock_plan: Some([0, 0, 0]),
            // Usual day: KES 100 out; regular bills KES 12,000 a month = 400 a day.
            last_28: Some(Pnl {
                sales: 0,
                cost_of_goods: 0,
                expenses: 280_000,
            }),
            regular_monthly: 1_200_000,
            ..Facts::default()
        };
        assert_eq!(
            render(&f, "en"),
            "\n\nMoney\nPlan to spend: tomorrow ≈ KES 400 · this week ≈ KES 2,800 · this month ≈ KES 12,000"
        );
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
            ..Facts::default()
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
