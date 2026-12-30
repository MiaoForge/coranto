//! Process-wide accounting for automatic reads only. Manual operations never wait for this budget.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use coranto_core::inbox::PrRefreshStatus;
use serde_json::Value;

use crate::{parse_rfc3339_unix_secs, GithubError};

const HOURLY_POINTS: u32 = 1000;

#[derive(Debug, Default)]
pub struct RefreshBudget(Mutex<Ledger>);

#[derive(Debug, Default)]
struct Ledger {
    charges: VecDeque<(u64, u32)>,
    spent: u32,
    quota: Option<(u32, u32, u64)>,
    retry_at: u64,
    failures: u32,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Ledger {
    fn status(&mut self, at: u64) -> PrRefreshStatus {
        while self
            .charges
            .front()
            .is_some_and(|(t, _)| at.saturating_sub(*t) >= 3600)
        {
            if let Some((_, cost)) = self.charges.pop_front() {
                self.spent -= cost;
            }
        }
        self.quota = self.quota.filter(|(_, _, reset)| *reset > at);
        let mut until = self.retry_at;
        if let Some((remaining, limit, reset)) = self.quota {
            if remaining.saturating_mul(10) < limit {
                until = until.max(reset);
            }
        }
        if self.spent >= HOURLY_POINTS {
            if let Some((t, _)) = self.charges.front() {
                until = until.max(t + 3600);
            }
        }
        PrRefreshStatus {
            remaining: self.quota.map(|q| q.0),
            limit: self.quota.map(|q| q.1),
            spent: self.spent,
            paused_until: (until > at).then_some(until),
            ..Default::default()
        }
    }

    fn charge(&mut self, at: u64, cost: u32) {
        self.charges.push_back((at, cost));
        self.spent = self.spent.saturating_add(cost);
    }
}

impl RefreshBudget {
    pub fn status(&self) -> PrRefreshStatus {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status(now())
    }

    pub(crate) fn reserve(&self) -> Result<(), GithubError> {
        let mut ledger = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let at = now();
        if ledger.status(at).paused_until.is_some() {
            return Err(GithubError::RateLimited("automatic refresh paused".into()));
        }
        // Reserve before spawning gh so cancellation and simultaneous requests cannot evade accounting.
        ledger.charge(at, 1);
        Ok(())
    }

    pub(crate) fn observe(&self, data: &Value) {
        let mut ledger = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let at = now();
        if let Some(cost) = data["cost"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 1)
        {
            ledger.charge(at, cost - 1);
        }
        if let (Some(remaining), Some(limit), Some(reset)) = (
            data["remaining"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok()),
            data["limit"].as_u64().and_then(|n| u32::try_from(n).ok()),
            data["resetAt"]
                .as_str()
                .and_then(|r| parse_rfc3339_unix_secs(r).ok())
                .and_then(|r| u64::try_from(r).ok()),
        ) {
            if reset > at && limit > 0 {
                ledger.quota = Some((remaining, limit, reset));
            }
        }
        ledger.failures = 0;
    }

    pub(crate) fn limited(&self, headers: &str) {
        let mut ledger = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let at = now();
        let number = |key: &str| {
            headers
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .and_then(|(_, v)| v.trim().parse::<u64>().ok())
        };
        let reset = if number("x-ratelimit-remaining") == Some(0) {
            number("x-ratelimit-reset")
        } else {
            None
        };
        let fallback = 60u64 << ledger.failures.min(5);
        let retry = number("retry-after")
            .map(|s| at.saturating_add(s))
            .into_iter()
            .chain(reset)
            .filter(|t| *t > at)
            .max()
            .unwrap_or(at + fallback);
        ledger.retry_at = ledger.retry_at.max(retry);
        ledger.failures = ledger.failures.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rolling_budget_and_reset() {
        let mut l = Ledger::default();
        l.charge(1, 999);
        assert_eq!(l.status(2).paused_until, None);
        l.charge(3, 1);
        assert_eq!(l.status(4).paused_until, Some(3601));
        assert_eq!(l.status(3601).spent, 1);
        l.quota = Some((499, 5000, 4000));
        assert_eq!(l.status(3602).paused_until, Some(4000));
        assert_eq!(l.status(4000).paused_until, None);
    }
    #[test]
    fn retry_after_blocks_even_with_primary_points_left() {
        let budget = RefreshBudget::default();
        budget.reserve().unwrap();
        budget.observe(&serde_json::json!({"cost":3}));
        assert_eq!(budget.status().spent, 3);
        budget.limited("Retry-After: 120\r\nX-RateLimit-Remaining: 1000");
        assert!(budget.reserve().is_err());
    }
}
