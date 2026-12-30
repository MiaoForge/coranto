use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Input includes both cache categories. Output includes reasoning.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, TS)]
#[serde(rename_all = "camelCase")]
pub struct TokenCounts {
    #[ts(type = "number")]
    pub total_tokens: u64,
    #[ts(type = "number | null")]
    pub input_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub output_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub cached_read_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub cached_write_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub thought_tokens: Option<u64>,
}

impl TokenCounts {
    pub fn valid(&self) -> bool {
        let total = self.total_tokens;
        if total == 0 || total > 9_007_199_254_740_991 {
            return false;
        }
        let input = self
            .input_tokens
            .unwrap_or_else(|| total.saturating_sub(self.output_tokens.unwrap_or(0)));
        let output = self
            .output_tokens
            .unwrap_or_else(|| total.saturating_sub(self.input_tokens.unwrap_or(0)));
        input <= total
            && output <= total
            && (self.input_tokens.is_none()
                || self.output_tokens.is_none()
                || input + output == total)
            && self
                .cached_read_tokens
                .unwrap_or(0)
                .saturating_add(self.cached_write_tokens.unwrap_or(0))
                <= input
            && self.thought_tokens.unwrap_or(0) <= output
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, TS)]
pub struct TokenSample {
    pub model: Option<String>,
    pub counts: TokenCounts,
    #[ts(type = "number")]
    pub at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
pub struct SessionUsage {
    pub provider: String,
    pub session: String,
    pub sample: TokenSample,
    pub reported_usd: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, TS)]
pub struct QuotaWindow {
    pub label: String,
    pub remaining: f64,
    #[ts(type = "number | null")]
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, TS)]
pub struct UsageReport {
    pub windows: Vec<QuotaWindow>,
    pub records: Vec<SessionUsage>,
    pub partial: bool,
    #[ts(type = "number | null")]
    pub checked_at: Option<i64>,
    pub account: Option<String>,
}
