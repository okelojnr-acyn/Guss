//! Every question the model may pick, and the least role that may have it
//! answered. Checked in code before a question runs; linked to Friday, the
//! person's own Friday token is the second check (Friday re-checks role,
//! location and Guss's access to that app).

use guss_core::people::Role;
use guss_nlu::Question;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// The question's `kind` in the model's schema (`guss_nlu::dto`).
    pub kind: &'static str,
    /// Least role that may ask it.
    pub least: Role,
    /// The Friday app it reads when linked (None: Guss's own books only).
    pub friday_app: Option<&'static str>,
}

/// Below a manager, totals and reports count the person's own entries
/// (and a team leader's team): `Orchestrator::counted_events`.
pub const TOOLS: &[Tool] = &[
    Tool {
        kind: "stock_left",
        least: Role::Staff,
        friday_app: Some("inventory"),
    },
    Tool {
        kind: "totals",
        least: Role::Staff,
        friday_app: Some("invoicing"),
    },
    // One named customer: staff need it at the counter ("John says he paid").
    Tool {
        kind: "owed",
        least: Role::Staff,
        friday_app: None,
    },
    // Everyone's debts: the whole shop's money.
    Tool {
        kind: "owed_all",
        least: Role::Manager,
        friday_app: None,
    },
];

pub fn tool_for(q: &Question) -> &'static Tool {
    let kind = match q {
        Question::StockLeft { .. } => "stock_left",
        Question::Totals { .. } => "totals",
        Question::Owed { customer }
            if customer.as_deref().is_some_and(|c| !c.trim().is_empty()) =>
        {
            "owed"
        }
        Question::Owed { .. } => "owed_all",
    };
    TOOLS
        .iter()
        .find(|t| t.kind == kind)
        .expect("every question kind has a tool")
}

pub fn may(role: Role, q: &Question) -> bool {
    role >= tool_for(q).least
}
