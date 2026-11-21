//! Recursion guard for agent backends.
//!
//! Every request LampCode makes through an agent backend carries a hop marker,
//! `X-LampCode-Hop: <session id>:<n>` over HTTP and `LAMPCODE_HOP=<session id>:<n>` in the
//! environment of subprocesses. LampCode refuses anything that already went through itself
//! (a hop carrying a session id this process created) and anything past [`MAX_HOPS`] hops.
//!
//! What this can and cannot see: the marker only survives through software that forwards it.
//! ScoutCode, for one, scrubs foreign environment variables for its child agents and has no
//! hop header, so a loop that passes through it loses the marker. The guard therefore works on
//! LampCode's side: it counts the agent backends LampCode starts itself and refuses to start
//! more once the inherited marker says the chain is deep enough.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use specta::Type;
use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, OnceLock};

pub const HEADER: &str = "X-LampCode-Hop";
pub const ENV: &str = "LAMPCODE_HOP";
/// At most this many hops through agent backends. A hop carrying `n == MAX_HOPS` is the fourth.
pub const MAX_HOPS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub session_id: String,
    pub n: u32,
}

impl Hop {
    /// Parse `<session id>:<n>`. The id is a plain token (letters, digits, `-` and `_`).
    pub fn parse(s: &str) -> Option<Hop> {
        let (id, n) = s.trim().rsplit_once(':')?;
        if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return None;
        }
        Some(Hop {
            session_id: id.to_string(),
            n: n.parse().ok()?,
        })
    }

    /// The marker one hop further along.
    pub fn next(&self) -> Hop {
        Hop {
            session_id: self.session_id.clone(),
            n: self.n.saturating_add(1),
        }
    }

    /// Add the header to an outgoing request to an agent backend.
    pub fn apply(&self, headers: &mut HeaderMap) {
        if let Ok(v) = HeaderValue::from_str(&self.to_string()) {
            headers.insert(HeaderName::from_static("x-lampcode-hop"), v);
        }
    }
}

impl fmt::Display for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.session_id, self.n)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CeptionKind {
    /// The request already went through this LampCode.
    Loop,
    /// More than [`MAX_HOPS`] agent backends deep.
    TooDeep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("Provider-ception detected after {hops} hops")]
pub struct ProviderCeption {
    pub kind: CeptionKind,
    pub hops: u32,
}

/// Hop state of one LampCode process.
pub struct HopGuard {
    own_id: String,
    created: Mutex<HashSet<String>>,
    /// Marker found in the environment at startup: this LampCode was started by an agent backend.
    inherited: Option<Hop>,
}

impl HopGuard {
    /// `env_value` is `LAMPCODE_HOP` from this process's environment, if set. A value that does
    /// not parse is treated as a chain already at the limit: refusing is the safe reading.
    pub fn new(env_value: Option<&str>) -> Self {
        let own_id = uuid::Uuid::new_v4().simple().to_string();
        let inherited = env_value.map(|v| {
            Hop::parse(v).unwrap_or(Hop {
                session_id: "unknown".into(),
                n: MAX_HOPS,
            })
        });
        Self {
            created: Mutex::new(HashSet::from([own_id.clone()])),
            own_id,
            inherited,
        }
    }

    pub fn own_id(&self) -> &str {
        &self.own_id
    }

    pub fn inherited(&self) -> Option<&Hop> {
        self.inherited.as_ref()
    }

    /// Remember another session id as ours (for sessions this process hands out).
    pub fn register_created(&self, id: &str) {
        self.created.lock().unwrap().insert(id.to_string());
    }

    /// Refuse a request that already went through this LampCode, or is [`MAX_HOPS`] deep.
    pub fn check(&self, incoming: Option<&Hop>) -> Result<(), ProviderCeption> {
        let Some(h) = incoming else { return Ok(()) };
        if self.created.lock().unwrap().contains(&h.session_id) {
            return Err(ProviderCeption {
                kind: CeptionKind::Loop,
                hops: h.n,
            });
        }
        if h.n >= MAX_HOPS {
            return Err(ProviderCeption {
                kind: CeptionKind::TooDeep,
                hops: h.n,
            });
        }
        Ok(())
    }

    /// The marker to put on a request to an agent backend started from this process. Keeps the
    /// session id of the chain's first LampCode so the loop is recognised when it comes back.
    pub fn outgoing(&self) -> Result<Hop, ProviderCeption> {
        self.check(self.inherited.as_ref())?;
        Ok(match &self.inherited {
            Some(h) => h.next(),
            None => Hop {
                session_id: self.own_id.clone(),
                n: 1,
            },
        })
    }
}

static PROCESS: OnceLock<HopGuard> = OnceLock::new();

/// The guard for this process. The first call reads `LAMPCODE_HOP`; `run()` makes that call at startup.
pub fn process() -> &'static HopGuard {
    PROCESS.get_or_init(|| HopGuard::new(std::env::var(ENV).ok().as_deref()))
}

/// Check an incoming hop against this process.
pub fn check(incoming: Option<Hop>) -> Result<(), ProviderCeption> {
    process().check(incoming.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_round_trip() {
        let h = Hop::parse("abc-123:2").unwrap();
        assert_eq!(
            h,
            Hop {
                session_id: "abc-123".into(),
                n: 2
            }
        );
        assert_eq!(h.to_string(), "abc-123:2");
        assert_eq!(h.next().n, 3);
        for bad in ["", "x", ":1", "a b:1", "a:-1", "a:x", "a:1:z"] {
            assert!(Hop::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn header_is_applied() {
        let mut h = HeaderMap::new();
        Hop {
            session_id: "s".into(),
            n: 1,
        }
        .apply(&mut h);
        assert_eq!(h.get(HEADER).unwrap(), "s:1");
    }

    #[test]
    fn malformed_env_value_fails_closed() {
        let g = HopGuard::new(Some("garbage"));
        assert!(g.outgoing().is_err());
    }
}
