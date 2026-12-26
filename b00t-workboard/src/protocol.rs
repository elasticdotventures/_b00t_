//! Wire protocol for the central work-board server: newline-delimited JSON.
//!
//! Deliberately dumb — one request line, one response line, no framing library.
//! The response is **flat** (one optional field per op) rather than a nested
//! tagged enum: serde's internal tagging collides on nested enums and rejects
//! scalar variants, so flat is both simpler and robust. The bake-off (Rung 4)
//! may swap this transport entirely; the *primitives* and eval stay fixed.

use serde::{Deserialize, Serialize};

use crate::board::{ClaimResult, NodeInfo};

/// Operations the server understands.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Advertise,
    Claim,
    Heartbeat,
    Release,
    Match,
    Nodes,
}

/// A client request. Fields are optional per-op; the server validates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub op: Op,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub caps: Option<Vec<String>>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub ttl: Option<i64>,
    #[serde(default)]
    pub completed: Option<bool>,
}

impl Default for Request {
    /// Convenience for struct-update construction; `op` is always set explicitly
    /// by a real client, so the placeholder here is never sent.
    fn default() -> Self {
        Self {
            op: Op::Nodes,
            id: None,
            caps: None,
            fingerprint: None,
            node: None,
            ttl: None,
            completed: None,
        }
    }
}

/// Mirror of [`ClaimResult`] over the wire.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClaimOutcome {
    Winner,
    AlreadyClaimed { node: String },
    AlreadyCompleted,
}

impl From<&ClaimResult> for ClaimOutcome {
    fn from(value: &ClaimResult) -> Self {
        match value {
            ClaimResult::Winner => ClaimOutcome::Winner,
            ClaimResult::AlreadyClaimed { node } => ClaimOutcome::AlreadyClaimed { node: node.clone() },
            ClaimResult::AlreadyCompleted => ClaimOutcome::AlreadyCompleted,
        }
    }
}

impl From<ClaimOutcome> for ClaimResult {
    fn from(value: ClaimOutcome) -> Self {
        match value {
            ClaimOutcome::Winner => ClaimResult::Winner,
            ClaimOutcome::AlreadyClaimed { node } => ClaimResult::AlreadyClaimed { node },
            ClaimOutcome::AlreadyCompleted => ClaimResult::AlreadyCompleted,
        }
    }
}

/// A server response. Exactly one payload field is populated per op.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// `claim` outcome.
    #[serde(default)]
    pub claim: Option<ClaimOutcome>,
    /// `heartbeat` / `release` boolean.
    #[serde(default)]
    pub boolean: Option<bool>,
    /// `match` / `nodes` fleet.
    #[serde(default)]
    pub nodes: Option<Vec<NodeInfo>>,
}

impl Response {
    /// Acknowledgement (e.g. `advertise`).
    pub fn ack() -> Self {
        Self { ok: true, error: None, claim: None, boolean: None, nodes: None }
    }
    pub fn claim(outcome: ClaimOutcome) -> Self {
        Self { ok: true, error: None, claim: Some(outcome), boolean: None, nodes: None }
    }
    pub fn boolean(value: bool) -> Self {
        Self { ok: true, error: None, claim: None, boolean: Some(value), nodes: None }
    }
    pub fn nodes(nodes: Vec<NodeInfo>) -> Self {
        Self { ok: true, error: None, claim: None, boolean: None, nodes: Some(nodes) }
    }
    pub fn err(error: impl Into<String>) -> Self {
        Self { ok: false, error: Some(error.into()), claim: None, boolean: None, nodes: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_outcome_roundtrips_through_json() {
        let outcomes = vec![
            ClaimOutcome::Winner,
            ClaimOutcome::AlreadyClaimed { node: "n1".into() },
            ClaimOutcome::AlreadyCompleted,
        ];
        for outcome in outcomes {
            let json = serde_json::to_string(&outcome).unwrap();
            let back: ClaimOutcome = serde_json::from_str(&json).unwrap();
            let expected = match &outcome {
                ClaimOutcome::Winner => ClaimResult::Winner,
                ClaimOutcome::AlreadyClaimed { node } => ClaimResult::AlreadyClaimed { node: node.clone() },
                ClaimOutcome::AlreadyCompleted => ClaimResult::AlreadyCompleted,
            };
            assert_eq!(ClaimResult::from(back), expected);
        }
    }

    #[test]
    fn response_variants_roundtrip() {
        let cases = vec![
            Response::ack(),
            Response::claim(ClaimOutcome::Winner),
            Response::boolean(true),
            Response::nodes(vec![NodeInfo { id: "n".into(), caps: vec!["gguf".into()] }]),
        ];
        for resp in cases {
            let json = serde_json::to_string(&resp).unwrap();
            let back: Response = serde_json::from_str(&json).unwrap();
            assert_eq!(back.ok, resp.ok);
            assert_eq!(back.claim, resp.claim);
            assert_eq!(back.boolean, resp.boolean);
            assert_eq!(back.nodes, resp.nodes);
        }
    }

    #[test]
    fn request_deserializes_with_defaults() {
        let req: Request =
            serde_json::from_str(r#"{"op":"claim","fingerprint":"fp","node":"n","ttl":300}"#).unwrap();
        assert_eq!(req.op, Op::Claim);
        assert_eq!(req.ttl, Some(300));
        assert!(req.caps.is_none());
    }
}