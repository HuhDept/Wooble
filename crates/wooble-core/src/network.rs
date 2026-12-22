//! Network shield telemetry and bounded request log.

use std::collections::VecDeque;
use wooble_types::{RequestInfo, RuleDecision};

/// Maximum number of recent network events retained in memory.
pub const MAX_NETWORK_LOG: usize = 40;

/// Verdict recorded for a network request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkOutcome {
    Allowed,
    Blocked,
    Redirected(String),
}

impl NetworkOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Allowed => "ALLOW",
            Self::Blocked => "BLOCK",
            Self::Redirected(_) => "REDIR",
        }
    }

    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked)
    }

    pub fn is_redirected(&self) -> bool {
        matches!(self, Self::Redirected(_))
    }
}

/// Single network shield audit entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkEvent {
    pub host: String,
    pub url: String,
    pub resource_type: String,
    pub is_third_party: bool,
    pub outcome: NetworkOutcome,
}

/// Tracks request decisions made by `.wbl` network rules with a fixed memory ceiling.
#[derive(Debug, Default, Clone)]
pub struct NetworkShield {
    pub blocked_count: u64,
    pub allowed_count: u64,
    pub redirected_count: u64,
    recent: VecDeque<NetworkEvent>,
}

impl NetworkShield {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a request decision into counters and the bounded recent ring buffer.
    /// Private requests are only counted: their addresses must not outlive the private tabs.
    pub fn record(&mut self, req: &RequestInfo, decision: &RuleDecision, private: bool) {
        let outcome = match decision {
            RuleDecision::Allow => {
                self.allowed_count += 1;
                NetworkOutcome::Allowed
            }
            RuleDecision::Block => {
                self.blocked_count += 1;
                NetworkOutcome::Blocked
            }
            RuleDecision::Redirect(target) => {
                self.redirected_count += 1;
                NetworkOutcome::Redirected(target.clone())
            }
        };
        if private {
            return;
        }

        self.recent.push_front(NetworkEvent {
            host: req.host.clone(),
            url: req.url.clone(),
            resource_type: req.resource_type.clone(),
            is_third_party: req.is_third_party,
            outcome,
        });

        while self.recent.len() > MAX_NETWORK_LOG {
            self.recent.pop_back();
        }
    }

    /// Recent events ordered newest-first (at most [`MAX_NETWORK_LOG`]).
    pub fn recent(&self) -> &VecDeque<NetworkEvent> {
        &self.recent
    }

    /// Clear recent log entries while keeping cumulative counts intact.
    pub fn clear_log(&mut self) {
        self.recent.clear();
    }
}
