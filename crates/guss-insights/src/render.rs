use chrono::{DateTime, Datelike, NaiveDate, Utc};
use guss_core::store::TimeWindow;

use crate::aggregate::{ItemStat, ReportData};

/// The words a report uses, per language. Plain text: no markdown, no
/// emoji, one figure per line under a label.
struct Labels {
    report: &'static str,
    made: &'static str,
    sales: &'static str,
    on_invoices: &'static str,
    expenses: &'static str,
    stock_bought: &'static str,
    net: &'static str,
    margin: &'static str,
    other_currencies: &'static str,
    invoices: &'static str,
    best: &'static str,
    slow: &'static str,
    low: &'static str,
    left: &'static str,
    reorder_at: &'static str,
    declining: &'static str,
    recurring_in: &'static str,
    recurring_out: &'static str,
    sold: &'static str,
    to: &'static str,
    months: [&'static str; 12],
    windows: [&'static str; 6],
}

const EN: Labels = Labels {
    report: "Report",
    made: "Made",
    sales: "Sales",
    on_invoices: "Paid on invoices",
    expenses: "Expenses",
    stock_bought: "Stock bought",
    net: "Net (cash)",
    margin: "Gross margin (estimate)",
    other_currencies: "Other currencies (not converted)",
    invoices: "Invoices paid",
    best: "Best sellers",
    slow: "Slowest sellers",
    low: "Low stock",
    left: "left",
    reorder_at: "reorder at",
    declining: "Selling down, no reorder level set",
    recurring_in: "Recurring income (per month)",
    recurring_out: "Recurring costs (per month)",
    sold: "sold",
    to: "to",
    months: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    windows: [
        "Today",
        "This week",
        "This month",
        "Last 3 months",
        "Last week",
        "Last month",
    ],
};

const ID: Labels = Labels {
    report: "Laporan",
    made: "Dibuat",
    sales: "Penjualan",
    on_invoices: "Dibayar lewat invoice",
    expenses: "Pengeluaran",
    stock_bought: "Beli stok",
    net: "Bersih (kas)",
    margin: "Margin kotor (perkiraan)",
    other_currencies: "Mata uang lain (tidak dikonversi)",
    invoices: "Invoice dibayar",
    best: "Paling laku",
    slow: "Paling lambat",
    low: "Stok menipis",
    left: "tersisa",
    reorder_at: "pesan ulang di",
    declining: "Menurun, belum ada batas pesan ulang",
    recurring_in: "Pendapatan rutin (per bulan)",
    recurring_out: "Biaya rutin (per bulan)",
    sold: "terjual",
    to: "s.d.",
    months: [
        "Jan", "Feb", "Mar", "Apr", "Mei", "Jun", "Jul", "Agu", "Sep", "Okt", "Nov", "Des",
    ],
    windows: [
        "Hari ini",
        "Minggu ini",
        "Bulan ini",
        "3 bulan terakhir",
        "Minggu lalu",
        "Bulan lalu",
    ],
};

const SW: Labels = Labels {
    report: "Ripoti",
    made: "Imetolewa",
    sales: "Mauzo",
    on_invoices: "Zilizolipwa kwa ankara",
    expenses: "Matumizi",
    stock_bought: "Stoki iliyonunuliwa",
    net: "Faida halisi (pesa)",
    margin: "Faida ghafi (makadirio)",
    other_currencies: "Sarafu nyingine (hazijabadilishwa)",
    invoices: "Ankara zilizolipwa",
    best: "Vinavyouzwa zaidi",
    slow: "Vinavyouzwa polepole",
    low: "Stoki inakaribia kuisha",
    left: "zimebaki",
    reorder_at: "agiza ikifika",
    declining: "Vinashuka, havina kiwango cha kuagiza",
    recurring_in: "Mapato ya kila mwezi",
    recurring_out: "Gharama za kila mwezi",
    sold: "vimeuzwa",
    to: "hadi",
    months: [
        "Jan", "Feb", "Mac", "Apr", "Mei", "Jun", "Jul", "Ago", "Sep", "Okt", "Nov", "Des",
    ],
    windows: [
        "Leo",
        "Wiki hii",
        "Mwezi huu",
        "Miezi 3 iliyopita",
        "Wiki iliyopita",
        "Mwezi uliopita",
    ],
};

fn labels(language: &str) -> &'static Labels {
    match language {
        "id" => &ID,
        "sw" => &SW,
        _ => &EN,
    }
}

/// "17 Dec 2026" in the report's language.
pub fn day(d: NaiveDate, language: &str) -> String {
    let l = labels(language);
    format!("{} {} {}", d.day(), l.months[d.month0() as usize], d.year())
}

/// "17 Dec 2026, 14:05" in the shop's time zone.
pub fn day_and_time(at: DateTime<Utc>, timezone: &str, language: &str) -> String {
    let tz: chrono_tz::Tz = timezone.trim().parse().unwrap_or(chrono_tz::UTC);
    let local = at.with_timezone(&tz);
    format!(
        "{}, {}",
        day(local.date_naive(), language),
        local.format("%H:%M")
    )
}

/// "3" for whole counts, "1.50" otherwise.
fn qty(n: f64) -> String {
    if n.fract().abs() < 1e-9 {
        format!("{n:.0}")
    } else {
        format!("{n:.2}")
    }
}

fn joined(amounts: &[guss_core::money::CurrencyAmount]) -> String {
    amounts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" + ")
}

fn section(out: &mut String, title: &str, lines: Vec<String>) {
    if lines.is_empty() {
        return;
    }
    out.push_str("\n\n");
    out.push_str(title);
    for line in lines {
        out.push_str("\n- ");
        out.push_str(&line);
    }
}

fn sellers(items: &[ItemStat], sold: &str) -> Vec<String> {
    items
        .iter()
        .map(|i| {
            let money = joined(&i.revenue);
            if money.is_empty() {
                format!("{}: {} {sold}", i.item_name, qty(i.quantity))
            } else {
                format!("{}: {} {sold}, {money}", i.item_name, qty(i.quantity))
            }
        })
        .collect()
}

/// The report as plain labeled lines in "en", "id" or "sw": the period
/// with its dates and when it was made, the money, then the lists that
/// have something in them.
pub fn render_report(
    data: &ReportData,
    business_name: &str,
    language: &str,
    timezone: &str,
) -> String {
    render_report_at(data, business_name, language, timezone, Utc::now())
}

pub fn render_report_at(
    data: &ReportData,
    business_name: &str,
    language: &str,
    timezone: &str,
    now: DateTime<Utc>,
) -> String {
    let l = labels(language);
    let window = match data.window {
        TimeWindow::Day => 0,
        TimeWindow::Week => 1,
        TimeWindow::Month => 2,
        TimeWindow::Quarter => 3,
        TimeWindow::LastWeek => 4,
        TimeWindow::LastMonth => 5,
    };
    let (first, last) = data.window.days_in(now, timezone);
    let dates = if first == last {
        day(first, language)
    } else {
        format!("{} {} {}", day(first, language), l.to, day(last, language))
    };
    let t = &data.totals;
    let mut out = format!(
        "{}: {business_name}\n{}: {dates}\n{} {}\n\n{}: {}",
        l.report,
        l.windows[window],
        l.made,
        day_and_time(now, timezone, language),
        l.sales,
        t.revenue
    );
    if let Some(paid) = &data.invoices_paid {
        out.push_str(&format!("\n  {}: {paid}", l.on_invoices));
    }
    out.push_str(&format!("\n{}: {}", l.expenses, t.expenses));
    if t.stock_bought.amount.minor_units != 0 {
        out.push_str(&format!("\n{}: {}", l.stock_bought, t.stock_bought));
    }
    out.push_str(&format!("\n{}: {}", l.net, t.net_cash_basis));
    if let Some(m) = &data.gross_margin {
        out.push_str(&format!("\n{}: {m}", l.margin));
    }
    section(
        &mut out,
        l.other_currencies,
        data.other_currency_totals
            .iter()
            .map(|c| {
                format!(
                    "{}: {} {}, {} {}, {} {}, {} {}",
                    c.currency,
                    l.sales,
                    c.revenue,
                    l.expenses,
                    c.expenses,
                    l.stock_bought,
                    c.stock_bought,
                    l.net,
                    c.net_cash_basis
                )
            })
            .collect(),
    );
    section(
        &mut out,
        l.invoices,
        data.paid_invoices
            .iter()
            .map(|i| {
                let who = i
                    .customer
                    .as_deref()
                    .map(|c| format!(", {c}"))
                    .unwrap_or_default();
                format!(
                    "{}{who}, {}: {}",
                    i.number,
                    day_and_time(i.paid_at, timezone, language),
                    i.amount
                )
            })
            .collect(),
    );
    section(
        &mut out,
        l.best,
        sellers(&data.top_sellers_by_quantity, l.sold),
    );
    section(
        &mut out,
        l.slow,
        sellers(&data.bottom_sellers_by_quantity, l.sold),
    );
    section(
        &mut out,
        l.low,
        data.low_stock
            .iter()
            .map(|s| {
                let mut line = format!("{}: {} {}", s.item_name, qty(s.current_quantity), l.left);
                if let Some(at) = s.reorder_threshold {
                    line.push_str(&format!(", {} {}", l.reorder_at, qty(at)));
                }
                line
            })
            .collect(),
    );
    section(&mut out, l.declining, data.declining_no_threshold.clone());
    let recurring = |lines: &[crate::aggregate::MrrLine]| {
        lines
            .iter()
            .map(|m| format!("{}: {}", m.label, m.monthly_amount))
            .collect::<Vec<_>>()
    };
    section(&mut out, l.recurring_in, recurring(&data.recurring_revenue));
    section(
        &mut out,
        l.recurring_out,
        recurring(&data.recurring_expenses),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::{CurrencyTotals, ItemStat, MrrLine, PaidInvoice, ReportData};
    use chrono::TimeZone;
    use guss_core::money::CurrencyAmount;
    use guss_core::store::StockLevel;

    fn totals(revenue: f64, expenses: f64, currency: &str) -> CurrencyTotals {
        CurrencyTotals {
            currency: currency.into(),
            revenue: CurrencyAmount::new(revenue, currency),
            expenses: CurrencyAmount::new(expenses, currency),
            stock_bought: CurrencyAmount::new(0.0, currency),
            net_cash_basis: CurrencyAmount::new(revenue - expenses, currency),
        }
    }

    fn sample_report() -> ReportData {
        ReportData {
            window: TimeWindow::Month,
            currency: "USD".into(),
            totals: totals(1500.0, 200.0, "USD"),
            other_currency_totals: vec![],
            gross_margin: Some(CurrencyAmount::new(900.0, "USD")),
            top_sellers_by_quantity: vec![ItemStat {
                item_name: "rice".into(),
                quantity: 10.0,
                revenue: vec![CurrencyAmount::new(500.0, "USD")],
            }],
            bottom_sellers_by_quantity: vec![],
            top_sellers_by_revenue: vec![],
            low_stock: vec![StockLevel {
                item_name: "soap".into(),
                current_quantity: 2.0,
                reorder_threshold: Some(5.0),
            }],
            declining_no_threshold: vec!["candles".into()],
            recurring_revenue: vec![MrrLine {
                label: "Acme retainer".into(),
                monthly_amount: CurrencyAmount::new(433.0, "USD"),
            }],
            recurring_expenses: vec![],
            invoices_paid: None,
            paid_invoices: vec![],
        }
    }

    /// 17 Dec 2026, 14:05 in Nairobi.
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 11, 5, 0).unwrap()
    }

    fn en(report: &ReportData) -> String {
        render_report_at(report, "Acme Shop", "en", "Africa/Nairobi", now())
    }

    #[test]
    fn english_report_is_labeled_lines_with_the_dates() {
        let text = en(&sample_report());
        assert_eq!(
            text,
            "Report: Acme Shop\n\
             This month: 1 Dec 2026 to 17 Dec 2026\n\
             Made 17 Dec 2026, 14:05\n\
             \n\
             Sales: 1500.00 USD\n\
             Expenses: 200.00 USD\n\
             Net (cash): 1300.00 USD\n\
             Gross margin (estimate): 900.00 USD\n\
             \n\
             Best sellers\n\
             - rice: 10 sold, 500.00 USD\n\
             \n\
             Low stock\n\
             - soap: 2 left, reorder at 5\n\
             \n\
             Selling down, no reorder level set\n\
             - candles\n\
             \n\
             Recurring income (per month)\n\
             - Acme retainer: 433.00 USD"
        );
        assert!(!text.contains('*') && !text.contains('#'));
    }

    #[test]
    fn today_shows_one_date_and_paid_invoices_are_listed() {
        let mut report = sample_report();
        report.window = TimeWindow::Day;
        report.invoices_paid = Some(CurrencyAmount::new(300.0, "USD"));
        report.paid_invoices = vec![PaidInvoice {
            number: "INV-0012".into(),
            customer: Some("Mama Mboga".into()),
            paid_at: Utc.with_ymd_and_hms(2026, 12, 17, 6, 30, 0).unwrap(),
            amount: CurrencyAmount::new(300.0, "USD"),
        }];
        let text = en(&report);
        assert!(text.contains("\nToday: 17 Dec 2026\n"), "{text}");
        assert!(
            text.contains("\n  Paid on invoices: 300.00 USD\n"),
            "{text}"
        );
        assert!(
            text.contains("Invoices paid\n- INV-0012, Mama Mboga, 17 Dec 2026, 09:30: 300.00 USD"),
            "{text}"
        );
    }

    #[test]
    fn indonesian_and_swahili_reports_carry_the_figures() {
        let id = render_report_at(&sample_report(), "Toko Acme", "id", "UTC", now());
        assert!(
            id.starts_with("Laporan: Toko Acme\nBulan ini: 1 Des 2026 s.d. 17 Des 2026"),
            "{id}"
        );
        assert!(id.contains("Penjualan: 1500.00 USD") && id.contains("rice: 10 terjual"));
        let sw = render_report_at(&sample_report(), "Duka la Mama", "sw", "UTC", now());
        assert!(
            sw.starts_with("Ripoti: Duka la Mama\nMwezi huu: 1 Des 2026 hadi 17 Des 2026"),
            "{sw}"
        );
        assert!(sw.contains("Mauzo: 1500.00 USD") && sw.contains("soap: 2 zimebaki"));
    }

    #[test]
    fn other_currencies_get_their_own_section() {
        let mut report = sample_report();
        report.other_currency_totals = vec![totals(50.0, 0.0, "EUR")];
        let text = en(&report);
        assert!(text.contains(
            "Other currencies (not converted)\n- EUR: Sales 50.00 EUR, Expenses 0.00 EUR, Stock bought 0.00 EUR, Net (cash) 50.00 EUR"
        ), "{text}");
        assert!(!en(&sample_report()).contains("not converted"));
    }

    #[test]
    fn stock_bought_is_shown_only_when_there_was_some() {
        let mut report = sample_report();
        assert!(!en(&report).contains("Stock bought"));
        report.totals.stock_bought = CurrencyAmount::new(19500.0, "USD");
        assert!(en(&report).contains("\nStock bought: 19500.00 USD\n"));
    }

    #[test]
    fn last_month_names_the_whole_month() {
        let mut report = sample_report();
        report.window = TimeWindow::LastMonth;
        assert!(en(&report).contains("\nLast month: 1 Nov 2026 to 30 Nov 2026\n"));
    }
}
