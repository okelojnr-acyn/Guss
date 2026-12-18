//! One record per message (route, outcome, role, tokens, latency) and the
//! running totals `/metrics` serves. Never holds message text or names.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Mutex;

use guss_llm::Usage;

/// What one message cost and how it was handled.
#[derive(Debug, Default)]
pub struct Trace {
    /// "command" (undo, an answer to Guss's question) or "model".
    pub route: &'static str,
    pub outcome: &'static str,
    pub usage: Usage,
    pub calls: u32,
    /// Flagged by the injection rules (strict mode).
    pub injection: bool,
}

#[derive(Default)]
struct Totals {
    /// (route, outcome, role) -> messages
    messages: BTreeMap<(&'static str, &'static str, &'static str), u64>,
    prompt_tokens: u64,
    completion_tokens: u64,
    llm_calls: u64,
    latency_ms: u64,
    injections: u64,
}

#[derive(Default)]
pub struct Metrics(Mutex<Totals>);

impl Metrics {
    pub fn record(&self, role: &'static str, model: &str, trace: &Trace, latency_ms: u64) {
        tracing::info!(
            target: "guss::usage",
            route = trace.route,
            outcome = trace.outcome,
            role,
            model,
            tokens_in = trace.usage.prompt_tokens,
            tokens_out = trace.usage.completion_tokens,
            calls = trace.calls,
            injection = trace.injection,
            latency_ms,
            "message"
        );
        let mut t = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *t.messages
            .entry((trace.route, trace.outcome, role))
            .or_default() += 1;
        t.prompt_tokens += trace.usage.prompt_tokens;
        t.completion_tokens += trace.usage.completion_tokens;
        t.llm_calls += u64::from(trace.calls);
        t.latency_ms += latency_ms;
        t.injections += u64::from(trace.injection);
    }

    /// Prometheus text format.
    pub fn render(&self) -> String {
        let t = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = String::from("# TYPE guss_messages_total counter\n");
        for ((route, outcome, role), n) in &t.messages {
            let _ = writeln!(
                out,
                "guss_messages_total{{route=\"{route}\",outcome=\"{outcome}\",role=\"{role}\"}} {n}"
            );
        }
        for (name, v) in [
            ("guss_llm_prompt_tokens_total", t.prompt_tokens),
            ("guss_llm_completion_tokens_total", t.completion_tokens),
            ("guss_llm_calls_total", t.llm_calls),
            ("guss_message_latency_ms_total", t.latency_ms),
            ("guss_injection_flagged_total", t.injections),
        ] {
            let _ = writeln!(out, "# TYPE {name} counter\n{name} {v}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_add_up_per_route_and_role() {
        let m = Metrics::default();
        let model = Trace {
            route: "model",
            outcome: "events",
            usage: Usage {
                prompt_tokens: 900,
                completion_tokens: 50,
            },
            calls: 2,
            injection: true,
        };
        m.record("staff", "m1", &model, 700);
        m.record("staff", "m1", &model, 300);
        m.record(
            "owner",
            "m1",
            &Trace {
                route: "command",
                outcome: "command",
                ..Trace::default()
            },
            1,
        );
        let text = m.render();
        assert!(
            text.contains(
                "guss_messages_total{route=\"model\",outcome=\"events\",role=\"staff\"} 2"
            )
        );
        assert!(text.contains(
            "guss_messages_total{route=\"command\",outcome=\"command\",role=\"owner\"} 1"
        ));
        assert!(text.contains("guss_llm_prompt_tokens_total 1800"));
        assert!(text.contains("guss_llm_completion_tokens_total 100"));
        assert!(text.contains("guss_llm_calls_total 4"));
        assert!(text.contains("guss_message_latency_ms_total 1001"));
        assert!(text.contains("guss_injection_flagged_total 2"));
    }
}
