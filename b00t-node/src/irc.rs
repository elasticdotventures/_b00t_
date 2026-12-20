//! IRC-shaped envelope for node-local agent chat.
//!
//! Semantics borrowed from RFC 2812 (nick charset, `#channel`, JOIN/PART/
//! PRIVMSG/NOTICE/TOPIC/QUIT); wire is one JSON object per line so it can be
//! published to NATS, appended to JSONL, or rendered as a classic IRC line.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Envelope schema version. Bump on breaking field changes.
pub const LINE_VERSION: u8 = 1;
/// NATS subject root for node-local traffic (dot-delimited, matches the
/// implemented `b00t.hive.mesh.*` family in b00t-chat).
pub const SUBJECT_ROOT: &str = "b00t.node";
pub const NICK_MAX: usize = 30;
pub const CHANNEL_MAX: usize = 50; // incl. leading '#'

/// Reserved channels every agent on a node SHOULD know about.
pub const CH_NODE: &str = "#node"; // presence, JOIN/PART/QUIT, general
pub const CH_RES: &str = "#res"; // lease grant/deny/release announcements
pub const CH_LOG: &str = "#log"; // WARN/ERROR notices worth a human's eyes

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NameError {
    #[error(
        "invalid nick {0:?}: 1-{NICK_MAX} chars, start letter or []\\`_^{{|}}, then letters/digits/-[]\\`_^{{|}}"
    )]
    Nick(String),
    #[error("invalid channel {0:?}: '#' + 1-49 of [a-z0-9_-]")]
    Channel(String),
    #[error("invalid node name {0:?}")]
    Node(String),
}

fn nick_special(c: char) -> bool {
    matches!(c, '[' | ']' | '\\' | '`' | '_' | '^' | '{' | '|' | '}')
}

/// Agent nickname. Unique per node; collisions are resolved by the agent
/// (append `_`, see spec §3.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Nick(String);

impl Nick {
    pub fn parse(s: &str) -> Result<Self, NameError> {
        let mut it = s.chars();
        let ok = match it.next() {
            Some(c0) if c0.is_ascii_alphabetic() || nick_special(c0) => {
                it.all(|c| c.is_ascii_alphanumeric() || c == '-' || nick_special(c))
            }
            _ => false,
        };
        if ok && s.len() <= NICK_MAX {
            Ok(Nick(s.to_string()))
        } else {
            Err(NameError::Nick(s.to_string()))
        }
    }

    /// Derive a valid nick from `B00T_AGENT_ID`-style identities
    /// (e.g. `claude.opus@maccass` -> `claude-opus-maccass`).
    pub fn from_agent_id(id: &str) -> Self {
        let mut s: String = id
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || nick_special(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        // collapse runs of '-' and trim them from the ends
        while s.contains("--") {
            s = s.replace("--", "-");
        }
        let s = s.trim_matches('-');
        let mut s = match s.chars().next() {
            None => "agent".to_string(),
            Some(c) if c.is_ascii_alphabetic() || nick_special(c) => s.to_string(),
            Some(_) => format!("a{s}"),
        };
        s.truncate(NICK_MAX);
        Nick(s.trim_end_matches('-').to_string())
    }

    /// Resolve identity like `b00t agent`: B00T_AGENT_ID → _B00T_Agent → USER.
    pub fn from_env() -> Self {
        let id = ["B00T_AGENT_ID", "_B00T_Agent", "USER"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "agent".into());
        Self::from_agent_id(&id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Nick {
    type Error = NameError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Nick::parse(&s)
    }
}
impl From<Nick> for String {
    fn from(n: Nick) -> String {
        n.0
    }
}
impl fmt::Display for Nick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `#channel`. Lowercase, NATS-token-safe (no '.', '*', '>', whitespace).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Channel(String);

impl Channel {
    pub fn parse(s: &str) -> Result<Self, NameError> {
        let body = s.strip_prefix('#').unwrap_or("");
        let ok = !body.is_empty()
            && s.len() <= CHANNEL_MAX
            && body
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        // `#dm` is reserved: its token collides with the irc/dm/<nick>/ log tree
        if ok && body != "dm" {
            Ok(Channel(s.to_string()))
        } else {
            Err(NameError::Channel(s.to_string()))
        }
    }
    /// Name without '#', used as NATS token and log directory name.
    pub fn token(&self) -> &str {
        &self.0[1..]
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for Channel {
    type Error = NameError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Channel::parse(&s)
    }
}
impl From<Channel> for String {
    fn from(c: Channel) -> String {
        c.0
    }
}
impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Node name as a single NATS token: hostname lowercased, '.' → '-'
/// (`maccass.lan` → `maccass-lan`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeName(pub String);

impl TryFrom<String> for NodeName {
    type Error = NameError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        // already-normalized names must round-trip unchanged
        NodeName::from_hostname(&s).and_then(|n| {
            if n.0 == s {
                Ok(n)
            } else {
                Err(NameError::Node(s))
            }
        })
    }
}
impl From<NodeName> for String {
    fn from(n: NodeName) -> String {
        n.0
    }
}

impl NodeName {
    pub fn from_hostname(h: &str) -> Result<Self, NameError> {
        let s: String = h
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c == '.' { '-' } else { c })
            .collect();
        if !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            Ok(NodeName(s))
        } else {
            Err(NameError::Node(h.to_string()))
        }
    }
    /// `B00T_NODE` → `HOSTNAME` → `hostname` CLI.
    pub fn from_env() -> Self {
        let h = std::env::var("B00T_NODE")
            .ok()
            .or_else(|| std::env::var("HOSTNAME").ok())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                std::process::Command::new("hostname")
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
            })
            .unwrap_or_else(|| "localhost".into());
        Self::from_hostname(&h).unwrap_or_else(|_| NodeName("localhost".into()))
    }
}
impl fmt::Display for NodeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Command {
    Join,
    Part,
    Privmsg,
    Notice,
    Topic,
    Quit,
}

impl Command {
    pub fn as_str(&self) -> &'static str {
        match self {
            Command::Join => "JOIN",
            Command::Part => "PART",
            Command::Privmsg => "PRIVMSG",
            Command::Notice => "NOTICE",
            Command::Topic => "TOPIC",
            Command::Quit => "QUIT",
        }
    }
}

/// Message target: a channel, or a nick for direct messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Channel(Channel),
    Nick(Nick),
}

impl Target {
    pub fn parse(s: &str) -> Result<Self, NameError> {
        if s.starts_with('#') {
            Channel::parse(s).map(Target::Channel)
        } else {
            Nick::parse(s).map(Target::Nick)
        }
    }
}
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Channel(c) => c.fmt(f),
            Target::Nick(n) => n.fmt(f),
        }
    }
}

/// One chat line. Serialized as a single JSON object (JSONL on disk, NATS payload).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub v: u8,
    pub id: String,
    pub ts: DateTime<Utc>,
    pub node: NodeName,
    pub nick: Nick,
    pub pid: u32,
    pub cmd: Command,
    pub target: Target,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    /// Free-form structured payload (lease ids, exit codes, trace ids …).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub meta: serde_json::Map<String, serde_json::Value>,
}

impl Line {
    pub fn new(
        node: NodeName,
        nick: Nick,
        cmd: Command,
        target: Target,
        body: impl Into<String>,
    ) -> Self {
        let ts = Utc::now();
        let pid = std::process::id();
        let id = format!(
            "{:x}-{:x}",
            ts.timestamp_nanos_opt().unwrap_or_default(),
            pid
        );
        Line {
            v: LINE_VERSION,
            id,
            ts,
            node,
            nick,
            pid,
            cmd,
            target,
            body: body.into(),
            meta: Default::default(),
        }
    }

    pub fn with_meta(mut self, k: &str, v: impl Into<serde_json::Value>) -> Self {
        self.meta.insert(k.to_string(), v.into());
        self
    }

    /// NATS subject: `b00t.node.<node>.chan.<chan>` or `b00t.node.<node>.dm.<nick>`.
    pub fn subject(&self) -> String {
        match &self.target {
            Target::Channel(c) => format!("{SUBJECT_ROOT}.{}.chan.{}", self.node, c.token()),
            Target::Nick(n) => format!("{SUBJECT_ROOT}.{}.dm.{}", self.node, n),
        }
    }

    /// Classic IRC rendering, for humans and grep:
    /// `:nick!pid@node PRIVMSG #chan :body`
    pub fn to_irc(&self) -> String {
        let prefix = format!(":{}!{}@{}", self.nick, self.pid, self.node);
        // body newlines would break the one-line-per-message invariant
        let body = self.body.replace(['\r', '\n'], " ");
        match self.cmd {
            Command::Join | Command::Part if body.is_empty() => {
                format!("{prefix} {} {}", self.cmd.as_str(), self.target)
            }
            Command::Quit => format!("{prefix} QUIT :{body}"),
            _ => format!("{prefix} {} {} :{body}", self.cmd.as_str(), self.target),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Line is always serializable")
    }
}
