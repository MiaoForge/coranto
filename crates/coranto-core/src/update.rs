use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct UpdateStatus {
    pub current: String,
    pub latest: String,
    pub notes: String,
    pub signed: bool,
    pub checked_at: u32,
    pub stale: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct UpdateCheck {
    pub force: bool,
}
