use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    #[default]
    Requests,
    InputTokens,
    OutputTokens,
    TotalTokens,
    CostUsd,
    Concurrent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Limit {
    pub kind: LimitKind,
    pub window_secs: u64,
    pub cap_micros: i64,
}

/// A [`Limit`] as a request states it: an unknown field is an error. `Limit`
/// also reads stored rows, which a newer version may have written, and stays
/// lenient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitInput {
    pub kind: LimitKind,
    pub window_secs: u64,
    pub cap_micros: i64,
}

impl From<LimitInput> for Limit {
    fn from(input: LimitInput) -> Self {
        Self {
            kind: input.kind,
            window_secs: input.window_secs,
            cap_micros: input.cap_micros,
        }
    }
}

impl Limit {
    pub fn is_subset_of(&self, parent: &Limit) -> bool {
        self.kind == parent.kind
            && self.window_secs == parent.window_secs
            && self.cap_micros <= parent.cap_micros
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    #[default]
    Active,
    Revoked,
}
