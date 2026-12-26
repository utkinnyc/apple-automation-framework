//! Shared device contract for automation clients and offline replays.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: u8 = 1;
pub const MAX_REQUEST: usize = 64 * 1024;
pub const MAX_RESPONSE: usize = 32 * 1024 * 1024;
pub const DEFAULT_PORT: u16 = 8765;

pub fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Operation {
    Ping,
    Open,
    Snapshot,
    Screenshot,
    Press {
        x: f64,
        y: f64,
        settle: bool,
    },
    Pan {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        duration_ms: u64,
    },
    Clear {
        #[serde(rename = "ref")]
        reference: String,
        expected: String,
    },
    Close {
        keep_open: bool,
    },
}

impl Operation {
    /// The manager checks gestures before connecting. Direct RPC callers get the same checks.
    pub fn valid_gesture(&self) -> bool {
        let point = |x: f64, y: f64| x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0;
        match *self {
            Self::Press { x, y, .. } => point(x, y),
            Self::Pan {
                x,
                y,
                dx,
                dy,
                duration_ms,
            } => {
                point(x, y)
                    && point(x + dx, y + dy)
                    && (dx != 0.0 || dy != 0.0)
                    && (1..=60_000).contains(&duration_ms)
            }
            _ => true,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::Open => "open",
            Self::Snapshot => "snapshot",
            Self::Screenshot => "screenshot",
            Self::Press { .. } => "press",
            Self::Pan { .. } => "pan",
            Self::Clear { .. } => "clear",
            Self::Close { .. } => "close",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dispatched {
    No,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceError {
    pub code: String,
    pub message: String,
    pub dispatched: Dispatched,
}

impl DeviceError {
    pub fn rejected(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            dispatched: Dispatched::No,
        }
    }
    pub fn uncertain(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            dispatched: Dispatched::Unknown,
        }
    }
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for DeviceError {}

/// An implementation starts or attaches only when called, never during construction.
pub trait Device {
    fn execute(&mut self, op: Operation) -> Result<Value, DeviceError>;
}

/// Generated from the same schema as the Swift runner.
pub mod wire {
    tonic::include_proto!("automation.runner.v1");
}

mod client;
pub use client::RunnerClient;
