//! Redis pub/sub agent communication and coordination
//!
//! Provides Redis-based communication channels for agent coordination,
//! session sharing, and distributed b00t operations using the redis crate.

use crate::B00tResult;
use crate::runtime_env::sandbox_root_cause_hint;
use anyhow::Context;
use futures::StreamExt;
use redis::{Client, Connection, ConnectionAddr, ConnectionInfo, RedisConnectionInfo};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Redis connection configuration
#[derive(Clone, Serialize, Deserialize)]
pub struct RedisConfig {
    pub host: String,
    pub port: u16,
    /// Optional password for authentication. Never logged or printed —
    /// [`std::fmt::Debug`] is hand-implemented below to redact it.
    pub password: Option<String>,
    pub database: u8,
    pub timeout_ms: u64,
    pub max_retries: u32,
}

/// Redacted Debug: shows host:port only, never the password. `#[derive(Debug)]`
/// would leak credentials into logs and error contexts (owner requirement:
/// the shared Valkey is passworded; credentials must not reach stderr).
impl std::fmt::Debug for RedisConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisConfig")
            .field("endpoint", &self.redacted_endpoint())
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .field("database", &self.database)
            .field("timeout_ms", &self.timeout_ms)
            .field("max_retries", &self.max_retries)
            .finish()
    }
}

impl Default for RedisConfig {
    fn default() -> Self {
        Self {
            host: "localhost".to_string(),
            port: 6379,
            password: None,
            database: 0,
            timeout_ms: 5000,
            max_retries: 3,
        }
    }
}

impl RedisConfig {
    /// Build Redis connection URL. The password rides on the wire but NEVER
    /// appears in the URL string: connection_url() feeds error contexts and
    /// logs, where credentials must not land.
    pub fn connection_url(&self) -> String {
        match &self.password {
            Some(_) => format!("redis://[redacted]@{}:{}", self.host, self.port),
            None => format!("redis://{}:{}/{}", self.host, self.port, self.database),
        }
    }

    /// "host:port" for logs / error messages — never carries credentials.
    pub fn redacted_endpoint(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Load config from the environment, in precedence order:
    /// 1. `B00T_REDIS_URL` (full URL, beats everything)
    /// 2. `REDIS_URL` (`redis://[:password@]host[:port][/db]`, also `rediss://`;
    ///    password may be percent-encoded)
    /// 3. `REDIS_HOST` / `REDIS_PORT` / `REDIS_PASSWORD`
    /// 4. env file: `B00T_REDIS_ENV_FILE` or `~/.config/b00t/redis.env`
    ///    (simple KEY=VALUE lines; refused — with a warning — if the file is
    ///    group/world readable, since it holds credentials)
    ///
    /// Falls back to [`RedisConfig::default`] (localhost:6379, no password)
    /// when nothing is configured. Never logs the password.
    pub fn from_env() -> B00tResult<Self> {
        // 1 + 2: URL variables.
        for var in ["B00T_REDIS_URL", "REDIS_URL"] {
            if let Ok(url) = std::env::var(var) {
                let url = url.trim().to_string();
                if url.is_empty() {
                    continue;
                }
                return parse_redis_url(&url).ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid {var}: expected redis://[[:]password@]host[:port][/db] \
                         (credentials in {var} are never logged)"
                    )
                });
            }
        }

        // 3: discrete host/port/password variables.
        let host = std::env::var("REDIS_HOST").ok().filter(|s| !s.trim().is_empty());
        let password = std::env::var("REDIS_PASSWORD").ok().filter(|s| !s.trim().is_empty());
        if host.is_some() || password.is_some() {
            let mut config = RedisConfig::default();
            if let Some(host) = host {
                config.host = host.trim().to_string();
            }
            if let Ok(port) = std::env::var("REDIS_PORT") {
                let port = port.trim().to_string();
                if !port.is_empty() {
                    config.port = port.parse().map_err(|_| {
                        anyhow::anyhow!("REDIS_PORT is not a valid port number: {port:?}")
                    })?;
                }
            }
            config.password = password.map(|p| p.trim().to_string());
            return Ok(config);
        }

        // 4: credentials file.
        let path = std::env::var("B00T_REDIS_ENV_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .filter(|h| !h.is_empty())
                    .map(|h| {
                        std::path::PathBuf::from(h)
                            .join(".config")
                            .join("b00t")
                            .join("redis.env")
                    })
            });
        let Some(path) = path else {
            return Ok(RedisConfig::default());
        };
        if let Some(config) = read_redis_env_file(&path)? {
            return Ok(config);
        }
        Ok(RedisConfig::default())
    }

    /// [`from_env`] with a stderr warning and default fallback instead of an
    /// error — for CLI entry points that must keep working when the
    /// environment is misconfigured. Warnings here are credential-free by
    /// construction (parse errors quote only the malformed shape, never the
    /// secret).
    pub fn from_env_or_default() -> Self {
        match Self::from_env() {
            Ok(config) => config,
            Err(err) => {
                eprintln!(
                    "⚠️  Redis config from environment rejected: {err} — using default (localhost:6379, no password)"
                );
                Self::default()
            }
        }
    }
}

/// Percent-decode a URL component (%XX hex escapes; malformed escapes are
/// kept verbatim). Hand-rolled to avoid a new dependency — passwords with
/// special characters arrive percent-encoded in REDIS_URL.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(h), Some(l)) = (hex_val(hi), hex_val(lo))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Parse `redis://[[:]password@]host[:port][/db]` (and `rediss://`, treated
/// the same — TLS termination is out of scope for the embedded client).
/// Returns `None` on malformed input. The parsed password is stored raw
/// (percent-decoded); callers must never log it.
pub fn parse_redis_url(url: &str) -> Option<RedisConfig> {
    let rest = if let Some(rest) = url.strip_prefix("rediss://") {
        rest
    } else if let Some(rest) = url.strip_prefix("redis://") {
        rest
    } else {
        return None;
    };
    // Split off the database index: /db (must parse as u8).
    let (authority, database) = match rest.split_once('/') {
        Some((authority, db)) if db.is_empty() => (authority, 0u8),
        Some((authority, db)) => (authority, db.parse().ok()?),
        None => (rest, 0u8),
    };
    // Optional credentials: [:password@] or [user:password@] — only the
    // password matters for Redis AUTH (user `default` is implied).
    let (creds, host_port) = match authority.split_once('@') {
        Some((creds, host_port)) => (Some(creds), host_port),
        None => (None, authority),
    };
    // An empty password (`redis://@host`) means no AUTH.
    let password = creds.and_then(|creds| {
        let password = match creds.split_once(':') {
            // user:password — take the password half.
            Some((_, password)) => password,
            // :password — empty user (the redis default), take the rest.
            None => creds,
        };
        Some(percent_decode(password)).filter(|p| !p.is_empty())
    });
    // host[:port] — IPv6 literals arrive as [::1]:6379.
    let (host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = match rest.strip_prefix(':') {
            Some(port) => port.parse().ok()?,
            None => 6379,
        };
        (host.to_string(), port)
    } else {
        match host_port.split_once(':') {
            Some((host, port)) => (host.to_string(), port.parse().ok()?),
            None => (host_port.to_string(), 6379),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some(RedisConfig {
        host,
        port,
        password,
        database,
        ..RedisConfig::default()
    })
}

/// Read a simple KEY=VALUE credentials file. Refuses (error + no data) when
/// the file is group/world readable — it holds credentials.
/// Supported keys: REDIS_URL, REDIS_HOST, REDIS_PORT, REDIS_PASSWORD.
/// `Ok(None)` when the file does not exist.
fn read_redis_env_file(path: &std::path::Path) -> B00tResult<Option<RedisConfig>> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(anyhow::anyhow!("cannot stat {}: {err}", path.display()));
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 {
            return Err(anyhow::anyhow!(
                "refusing to read {} — credentials file is group/world readable (chmod 600 {})",
                path.display(),
                path.display()
            ));
        }
    }
    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let mut url: Option<String> = None;
    let mut host: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut password: Option<String> = None;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').to_string();
        match key {
            "REDIS_URL" => url = Some(value),
            "REDIS_HOST" => host = Some(value),
            "REDIS_PORT" => port = value.parse().ok(),
            "REDIS_PASSWORD" => password = Some(value),
            _ => {}
        }
    }
    if let Some(url) = url {
        return parse_redis_url(&url).map(Some).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid REDIS_URL in {}: expected redis://[[:]password@]host[:port][/db]",
                path.display()
            )
        });
    }
    if host.is_none() && port.is_none() && password.is_none() {
        return Ok(None);
    }
    let mut config = RedisConfig::default();
    if let Some(host) = host {
        config.host = host;
    }
    if let Some(port) = port {
        config.port = port;
    }
    config.password = password;
    Ok(Some(config))
}

/// Agent message types for pub/sub communication
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum AgentMessage {
    /// Agent status update
    Status {
        agent_id: String,
        status: AgentStatus,
        timestamp: chrono::DateTime<chrono::Utc>,
    },
    /// Task coordination
    Task {
        task_id: String,
        action: TaskAction,
        agent_id: String,
        payload: serde_json::Value,
    },
    /// Session state change
    Session {
        session_id: String,
        event: SessionEvent,
        data: HashMap<String, serde_json::Value>,
    },
    /// System broadcast
    Broadcast {
        message: String,
        priority: BroadcastPriority,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AgentStatus {
    Online,
    Busy,
    Idle,
    Offline,
    Error(String),
}

impl std::fmt::Display for AgentStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Online => write!(f, "online"),
            Self::Busy => write!(f, "busy"),
            Self::Idle => write!(f, "idle"),
            Self::Offline => write!(f, "offline"),
            Self::Error(e) => write!(f, "error({})", e),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TaskAction {
    Claim,
    Complete,
    Failed,
    Progress,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SessionEvent {
    Created,
    Updated,
    Destroyed,
    Checkpoint,
    Lock,
    Unlock,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum BroadcastPriority {
    Low,
    Normal,
    High,
    Critical,
}

/// Redis pub/sub communication hub for b00t agents
#[derive(Clone)]
pub struct RedisComms {
    client: Client,
    config: RedisConfig,
    agent_id: String,
}

impl RedisComms {
    /// Create new Redis communication hub
    pub fn new(config: RedisConfig, agent_id: String) -> B00tResult<Self> {
        // 🤓 credentials are handed to the client structurally, never via a
        // URL string: connection strings end up in error contexts and logs,
        // and a passworded shared Valkey (owner requirement) must not leak
        // through either path.
        let info = ConnectionInfo {
            addr: ConnectionAddr::Tcp(config.host.clone(), config.port),
            redis: RedisConnectionInfo {
                db: i64::from(config.database),
                username: None,
                password: config.password.clone(),
                ..Default::default()
            },
        };
        let client = Client::open(info).context("Failed to create Redis client")?;

        Ok(Self {
            client,
            config,
            agent_id,
        })
    }

    /// Redacted "host:port" endpoint for logs / error messages — never
    /// carries credentials.
    pub fn endpoint(&self) -> String {
        self.config.redacted_endpoint()
    }

    /// Get Redis connection
    fn get_connection(&self) -> B00tResult<Connection> {
        let conn = self.client.get_connection().with_context(|| {
            let mut message = "Failed to get Redis connection".to_string();
            if let Some(hint) = sandbox_root_cause_hint("Redis TCP connectivity") {
                message.push(' ');
                message.push_str(&hint);
            } else {
                // Generic remediation for the common "Redis just isn't running
                // locally" case (issue #83). Redis is optional for agent
                // discovery — after that fix it's only needed for the live
                // coordination paths (message/delegate/vote/etc).
                message.push_str(
                    " Redis does not appear to be reachable. If you need the \
                    live agent-coordination features (message/delegate/vote), \
                    start a local Redis, e.g.: \
                    `podman run -d --name redis -p 6379:6379 redis:7-alpine`. \
                    `b00t agent discover`/`agent capability`/`agent workers` work fine without \
                    Redis — they fall back to local _b00t_/*.agent.toml.",
                );
            }
            message
        })?;

        // Note: Redis crate handles timeouts internally via connection configuration
        Ok(conn)
    }

    /// Check if Redis is available and responsive
    pub fn is_available(&self) -> bool {
        self.ping().unwrap_or(false)
    }

    /// Ping Redis server
    pub fn ping(&self) -> B00tResult<bool> {
        let mut conn = self.get_connection()?;
        let pong: String = redis::cmd("PING")
            .query(&mut conn)
            .context("Failed to ping Redis server")?;
        Ok(pong == "PONG")
    }

    /// Publish message to a channel
    pub fn publish(&self, channel: &str, message: &AgentMessage) -> B00tResult<i32> {
        let mut conn = self.get_connection()?;
        let json_message =
            serde_json::to_string(message).context("Failed to serialize agent message")?;

        let subscribers: i32 = redis::cmd("PUBLISH")
            .arg(channel)
            .arg(json_message)
            .query(&mut conn)
            .context("Failed to publish message to Redis")?;

        Ok(subscribers)
    }

    /// Create a new PubSub connection for subscribing to channels
    /// Note: PubSub in Redis crate requires special handling - see examples in tests
    pub fn get_pubsub_client(&self) -> B00tResult<Client> {
        // Return client for PubSub operations - the caller will need to handle
        // the connection lifecycle for subscription operations
        Ok(self.client.clone())
    }

    /// Publish agent status update
    pub fn publish_status(&self, status: AgentStatus) -> B00tResult<i32> {
        let message = AgentMessage::Status {
            agent_id: self.agent_id.clone(),
            status,
            timestamp: chrono::Utc::now(),
        };

        self.publish("b00t:agents:status", &message)
    }

    /// Publish task coordination message
    pub fn publish_task(
        &self,
        task_id: &str,
        action: TaskAction,
        payload: serde_json::Value,
    ) -> B00tResult<i32> {
        let message = AgentMessage::Task {
            task_id: task_id.to_string(),
            action,
            agent_id: self.agent_id.clone(),
            payload,
        };

        self.publish("b00t:tasks:coordination", &message)
    }

    /// Publish session event
    pub fn publish_session(
        &self,
        session_id: &str,
        event: SessionEvent,
        data: HashMap<String, serde_json::Value>,
    ) -> B00tResult<i32> {
        let message = AgentMessage::Session {
            session_id: session_id.to_string(),
            event,
            data,
        };

        self.publish("b00t:sessions:events", &message)
    }

    /// Publish system broadcast
    pub fn broadcast(
        &self,
        message: &str,
        priority: BroadcastPriority,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> B00tResult<i32> {
        let msg = AgentMessage::Broadcast {
            message: message.to_string(),
            priority,
            expires_at,
        };

        self.publish("b00t:system:broadcast", &msg)
    }

    /// Get Redis server info
    pub fn get_server_info(&self) -> B00tResult<HashMap<String, String>> {
        let mut conn = self.get_connection()?;
        let info: String = redis::cmd("INFO")
            .arg("server")
            .query(&mut conn)
            .context("Failed to get Redis server info")?;

        let mut result = HashMap::new();
        for line in info.lines() {
            if line.contains(':') && !line.starts_with('#') {
                let parts: Vec<&str> = line.splitn(2, ':').collect();
                if parts.len() == 2 {
                    result.insert(parts[0].to_string(), parts[1].trim().to_string());
                }
            }
        }

        Ok(result)
    }

    /// Set a key-value pair in Redis
    pub fn set(&self, key: &str, value: &str) -> B00tResult<()> {
        let mut conn = self.get_connection()?;
        let _: () = redis::cmd("SET")
            .arg(key)
            .arg(value)
            .query(&mut conn)
            .context("Failed to SET key in Redis")?;
        Ok(())
    }

    /// Set a key-value pair with expiration
    pub fn setex(&self, key: &str, value: &str, seconds: usize) -> B00tResult<()> {
        let mut conn = self.get_connection()?;
        let _: () = redis::cmd("SETEX")
            .arg(key)
            .arg(seconds)
            .arg(value)
            .query(&mut conn)
            .context("Failed to SETEX key in Redis")?;
        Ok(())
    }

    /// Get a value from Redis
    pub fn get(&self, key: &str) -> B00tResult<Option<String>> {
        let mut conn = self.get_connection()?;
        let result: Option<String> = redis::cmd("GET")
            .arg(key)
            .query(&mut conn)
            .context("Failed to GET key from Redis")?;
        Ok(result)
    }

    /// Increment a numeric value in Redis
    pub fn incr(&self, key: &str) -> B00tResult<i64> {
        let mut conn = self.get_connection()?;
        let result: i64 = redis::cmd("INCR")
            .arg(key)
            .query(&mut conn)
            .context("Failed to INCR key in Redis")?;
        Ok(result)
    }

    /// Increment by a specific amount
    pub fn incrby(&self, key: &str, increment: i64) -> B00tResult<i64> {
        let mut conn = self.get_connection()?;
        let result: i64 = redis::cmd("INCRBY")
            .arg(key)
            .arg(increment)
            .query(&mut conn)
            .context("Failed to INCRBY key in Redis")?;
        Ok(result)
    }

    /// Decrement a numeric value in Redis
    pub fn decr(&self, key: &str) -> B00tResult<i64> {
        let mut conn = self.get_connection()?;
        let result: i64 = redis::cmd("DECR")
            .arg(key)
            .query(&mut conn)
            .context("Failed to DECR key in Redis")?;
        Ok(result)
    }

    /// Delete a key from Redis
    pub fn del(&self, key: &str) -> B00tResult<i32> {
        let mut conn = self.get_connection()?;
        let result: i32 = redis::cmd("DEL")
            .arg(key)
            .query(&mut conn)
            .context("Failed to DEL key from Redis")?;
        Ok(result)
    }

    /// Check if key exists
    pub fn exists(&self, key: &str) -> B00tResult<bool> {
        let mut conn = self.get_connection()?;
        let result: i32 = redis::cmd("EXISTS")
            .arg(key)
            .query(&mut conn)
            .context("Failed to check if key EXISTS in Redis")?;
        Ok(result > 0)
    }

    /// Set expiration on a key
    pub fn expire(&self, key: &str, seconds: usize) -> B00tResult<bool> {
        let mut conn = self.get_connection()?;
        let result: i32 = redis::cmd("EXPIRE")
            .arg(key)
            .arg(seconds)
            .query(&mut conn)
            .context("Failed to set EXPIRE on key in Redis")?;
        Ok(result == 1)
    }

    /// Execute a Lua script with the given KEYS and ARGV, returning the raw
    /// string result (caller parses further, e.g. as JSON). Uses a plain
    /// `EVAL` command rather than `redis::Script` so no new crate feature
    /// flag is needed -- matches this file's existing `redis::cmd(...)` style.
    pub fn eval_script(&self, script: &str, keys: &[String], args: &[String]) -> B00tResult<String> {
        let mut conn = self.get_connection()?;
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(script).arg(keys.len());
        for k in keys {
            cmd.arg(k);
        }
        for a in args {
            cmd.arg(a);
        }
        cmd.query(&mut conn).context("Failed to EVAL script on Redis")
    }

    /// Get hash field
    pub fn hget(&self, key: &str, field: &str) -> B00tResult<Option<String>> {
        let mut conn = self.get_connection()?;
        let result: Option<String> = redis::cmd("HGET")
            .arg(key)
            .arg(field)
            .query(&mut conn)
            .context("Failed to HGET from Redis hash")?;
        Ok(result)
    }

    /// Set hash field
    pub fn hset(&self, key: &str, field: &str, value: &str) -> B00tResult<i32> {
        let mut conn = self.get_connection()?;
        let result: i32 = redis::cmd("HSET")
            .arg(key)
            .arg(field)
            .arg(value)
            .query(&mut conn)
            .context("Failed to HSET in Redis hash")?;
        Ok(result)
    }

    /// Get all hash fields and values
    pub fn hgetall(&self, key: &str) -> B00tResult<HashMap<String, String>> {
        let mut conn = self.get_connection()?;
        let result: HashMap<String, String> = redis::cmd("HGETALL")
            .arg(key)
            .query(&mut conn)
            .context("Failed to HGETALL from Redis hash")?;
        Ok(result)
    }

    /// Remove one field from a hash. Returns true when a field was removed.
    /// Used to lazily reap stale legacy-registry entries (REQ 1).
    pub fn hdel(&self, key: &str, field: &str) -> B00tResult<bool> {
        let mut conn = self.get_connection()?;
        let removed: i32 = redis::cmd("HDEL")
            .arg(key)
            .arg(field)
            .query(&mut conn)
            .context("Failed to HDEL from Redis hash")?;
        Ok(removed > 0)
    }

    /// SCAN the keyspace for a pattern (cursor loop, never KEYS — KEYS
    /// blocks the shared Valkey instance for the whole keyspace and this
    /// registry is shared with production-ish workloads). Capped at 10_000
    /// matches so a runaway keyspace can't exhaust memory.
    pub fn scan(&self, pattern: &str) -> B00tResult<Vec<String>> {
        let mut conn = self.get_connection()?;
        let mut cursor: u64 = 0;
        let mut out: Vec<String> = Vec::new();
        loop {
            let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(pattern)
                .arg("COUNT")
                .arg(100u8)
                .query(&mut conn)
                .context("Failed to SCAN Redis keyspace")?;
            out.extend(keys);
            cursor = next;
            if cursor == 0 || out.len() >= 10_000 {
                break;
            }
        }
        Ok(out)
    }

    /// Poll for messages published to a channel (blocking with timeout).
    ///
    /// This is a simplified pub/sub that polls for recent messages.
    /// For production, use a dedicated RedisSubscriber with async streams.
    pub async fn poll_channel_messages(
        &self,
        channel: &str,
        timeout_secs: u64,
    ) -> B00tResult<Vec<String>> {
        // For now, return empty - full pub/sub implementation deferred to Phase 3
        // This allows compilation while we implement the message router
        let _ = (channel, timeout_secs);
        Ok(Vec::new())
    }

    /// Create a pub/sub subscriber (stub for Phase 2)
    ///
    /// Returns a `RedisSubscriber` that can subscribe to multiple channels.
    pub fn create_subscriber(&self) -> B00tResult<RedisSubscriber> {
        RedisSubscriber::new(self.client.clone())
    }
}

/// Redis pub/sub subscriber with full async message streaming.
pub struct RedisSubscriber {
    client: Client,
    pubsub: Option<redis::aio::PubSub>,
    subscriptions: Vec<String>,
}

impl RedisSubscriber {
    /// Create a new subscriber from a Redis client.
    pub fn new(client: Client) -> B00tResult<Self> {
        Ok(Self {
            client,
            pubsub: None,
            subscriptions: Vec::new(),
        })
    }

    /// Subscribe to one or more channels.
    pub async fn subscribe(&mut self, channels: &[&str]) -> B00tResult<()> {
        // Create PubSub connection if not exists
        if self.pubsub.is_none() {
            let pubsub = self
                .client
                .get_async_pubsub()
                .await
                .context("Failed to create async PubSub connection")?;
            self.pubsub = Some(pubsub);
        }

        let pubsub = self
            .pubsub
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("PubSub not initialized"))?;

        for channel in channels {
            pubsub
                .subscribe(*channel)
                .await
                .context(format!("Failed to subscribe to channel: {}", channel))?;
            self.subscriptions.push(channel.to_string());
            tracing::debug!("Subscribed to Redis channel: {}", channel);
        }

        Ok(())
    }

    /// Unsubscribe from channels.
    pub async fn unsubscribe(&mut self, channels: &[&str]) -> B00tResult<()> {
        if let Some(pubsub) = self.pubsub.as_mut() {
            for channel in channels {
                pubsub
                    .unsubscribe(*channel)
                    .await
                    .context(format!("Failed to unsubscribe from channel: {}", channel))?;
                self.subscriptions.retain(|s| s != channel);
                tracing::debug!("Unsubscribed from Redis channel: {}", channel);
            }
        }
        Ok(())
    }

    /// Get the next message from any subscribed channel.
    ///
    /// Returns `None` if the connection is closed or an error occurs.
    pub async fn next_message(&mut self) -> B00tResult<Option<PubSubMessage>> {
        if let Some(pubsub) = self.pubsub.as_mut() {
            let msg = pubsub
                .on_message()
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("PubSub stream closed"))?;

            let channel = msg.get_channel_name().to_string();
            let payload: String = msg.get_payload().context("Failed to get message payload")?;

            Ok(Some(PubSubMessage { channel, payload }))
        } else {
            Ok(None)
        }
    }

    /// Get list of active subscriptions.
    pub fn subscriptions(&self) -> &[String] {
        &self.subscriptions
    }

    /// Close the pub/sub connection.
    pub async fn close(mut self) -> B00tResult<()> {
        if let Some(mut pubsub) = self.pubsub.take() {
            for channel in &self.subscriptions {
                pubsub
                    .unsubscribe(channel)
                    .await
                    .context(format!("Failed to unsubscribe from {}", channel))?;
            }
            tracing::debug!("Closed Redis PubSub connection");
        }
        Ok(())
    }
}

/// A message received from Redis pub/sub.
#[derive(Debug, Clone)]
pub struct PubSubMessage {
    pub channel: String,
    pub payload: String,
}

/// Redis-based session storage backend
pub struct RedisSessionStorage {
    redis: RedisComms,
    session_prefix: String,
}

impl RedisSessionStorage {
    /// Create new Redis session storage
    pub fn new(config: RedisConfig, session_prefix: Option<String>) -> B00tResult<Self> {
        let agent_id = format!("session-{}", uuid::Uuid::new_v4());
        let redis = RedisComms::new(config, agent_id)?;

        Ok(Self {
            redis,
            session_prefix: session_prefix.unwrap_or_else(|| "b00t:session".to_string()),
        })
    }

    /// Check if Redis backend is available
    pub fn is_available(&self) -> bool {
        self.redis.is_available()
    }

    /// Get session key
    fn session_key(&self, session_id: &str, key: &str) -> String {
        format!("{}:{}:{}", self.session_prefix, session_id, key)
    }

    /// Set session value
    pub fn set_session_value(&self, session_id: &str, key: &str, value: &str) -> B00tResult<()> {
        let redis_key = self.session_key(session_id, key);
        self.redis.set(&redis_key, value)
    }

    /// Set session value with expiration
    pub fn set_session_value_ex(
        &self,
        session_id: &str,
        key: &str,
        value: &str,
        seconds: usize,
    ) -> B00tResult<()> {
        let redis_key = self.session_key(session_id, key);
        self.redis.setex(&redis_key, value, seconds)
    }

    /// Get session value
    pub fn get_session_value(&self, session_id: &str, key: &str) -> B00tResult<Option<String>> {
        let redis_key = self.session_key(session_id, key);
        self.redis.get(&redis_key)
    }

    /// Increment session counter
    pub fn incr_session_counter(&self, session_id: &str, key: &str) -> B00tResult<i64> {
        let redis_key = self.session_key(session_id, key);
        self.redis.incr(&redis_key)
    }

    /// Delete session key
    pub fn delete_session_key(&self, session_id: &str, key: &str) -> B00tResult<bool> {
        let redis_key = self.session_key(session_id, key);
        Ok(self.redis.del(&redis_key)? > 0)
    }

    /// Store entire session as hash
    pub fn store_session_hash(
        &self,
        session_id: &str,
        data: &HashMap<String, String>,
    ) -> B00tResult<()> {
        let hash_key = format!("{}:{}", self.session_prefix, session_id);
        for (field, value) in data {
            self.redis.hset(&hash_key, field, value)?;
        }
        Ok(())
    }

    /// Get entire session as hash
    pub fn get_session_hash(&self, session_id: &str) -> B00tResult<HashMap<String, String>> {
        let hash_key = format!("{}:{}", self.session_prefix, session_id);
        self.redis.hgetall(&hash_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redis_config_default() {
        let config = RedisConfig::default();
        assert_eq!(config.host, "localhost");
        assert_eq!(config.port, 6379);
        assert_eq!(config.database, 0);
    }

    #[test]
    fn test_redis_config_connection_url_redacts_password() {
        let config = RedisConfig {
            host: "localhost".to_string(),
            port: 6379,
            password: Some("secret".to_string()),
            database: 1,
            timeout_ms: 5000,
            max_retries: 3,
        };

        // The password must NEVER appear in the URL string — it feeds error
        // contexts and logs.
        assert_eq!(config.connection_url(), "redis://[redacted]@localhost:6379");
        assert!(!config.connection_url().contains("secret"));
        assert_eq!(config.redacted_endpoint(), "localhost:6379");

        let config_no_pass = RedisConfig {
            password: None,
            ..config
        };
        assert_eq!(config_no_pass.connection_url(), "redis://localhost:6379/1");
    }

    #[test]
    fn test_redis_config_debug_redacts_password() {
        let config = RedisConfig {
            host: "valkey.internal".to_string(),
            port: 6380,
            password: Some("hunter2".to_string()),
            database: 2,
            timeout_ms: 5000,
            max_retries: 3,
        };
        let debug = format!("{config:?}");
        assert!(debug.contains("[redacted]"), "debug must redact: {debug}");
        assert!(!debug.contains("hunter2"), "debug leaked password!");
        assert!(debug.contains("valkey.internal:6380"));
    }

    #[test]
    fn test_parse_redis_url_table() {
        // Plain, no credentials.
        let c = parse_redis_url("redis://localhost:6379").unwrap();
        assert_eq!((c.host.as_str(), c.port, c.password, c.database), ("localhost", 6379, None, 0));
        // With password (empty user).
        let c = parse_redis_url("redis://:secret@db.internal:6380").unwrap();
        assert_eq!(c.host, "db.internal");
        assert_eq!(c.port, 6380);
        assert_eq!(c.password.as_deref(), Some("secret"));
        // With user:password.
        let c = parse_redis_url("redis://default:s3cret@db.internal:6380").unwrap();
        assert_eq!(c.password.as_deref(), Some("s3cret"));
        // Percent-encoded special characters.
        let c = parse_redis_url("redis://:p%40ss%3Aw0rd%2F1@db.internal:6380").unwrap();
        assert_eq!(c.password.as_deref(), Some("p@ss:w0rd/1"));
        // rediss:// is accepted (TLS termination out of scope).
        let c = parse_redis_url("rediss://:secret@secure.internal:6380").unwrap();
        assert_eq!(c.host, "secure.internal");
        assert_eq!(c.password.as_deref(), Some("secret"));
        // Database index.
        let c = parse_redis_url("redis://localhost:6379/3").unwrap();
        assert_eq!(c.database, 3);
        // Trailing slash with empty db.
        let c = parse_redis_url("redis://localhost:6379/").unwrap();
        assert_eq!(c.database, 0);
        // IPv6 literal.
        let c = parse_redis_url("redis://[::1]:6380/2").unwrap();
        assert_eq!(c.host, "::1");
        assert_eq!(c.port, 6380);
        assert_eq!(c.database, 2);
        // Malformed inputs.
        assert!(parse_redis_url("http://localhost:6379").is_none());
        assert!(parse_redis_url("redis://").is_none());
        assert!(parse_redis_url("redis://localhost:notaport").is_none());
        assert!(parse_redis_url("redis://localhost:6379/999").is_none());
    }

    /// Serializes env-var mutation across tests in this binary.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn apply_redis_env(vars: &[(&str, Option<&str>)]) {
        // SAFETY: callers must hold ENV_LOCK (edition 2024 marks env
        // mutation unsafe; the lock keeps sibling tests from observing the
        // mutation mid-flight).
        unsafe {
            for (key, value) in vars {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    #[test]
    fn test_redis_config_from_env_precedence() {
        const ALL_VARS: [(&str, Option<&str>); 6] = [
            ("B00T_REDIS_URL", None),
            ("REDIS_URL", None),
            ("REDIS_HOST", None),
            ("REDIS_PORT", None),
            ("REDIS_PASSWORD", None),
            ("B00T_REDIS_ENV_FILE", None),
        ];
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // Nothing set → default.
        apply_redis_env(&ALL_VARS);
        let c = RedisConfig::from_env().unwrap();
        assert_eq!((c.host.as_str(), c.port, c.password), ("localhost", 6379, None));

        // REDIS_URL alone.
        apply_redis_env(&[("REDIS_URL", Some("redis://:pw@redis.example:6380/4"))]);
        let c = RedisConfig::from_env().unwrap();
        assert_eq!(c.host, "redis.example");
        assert_eq!(c.port, 6380);
        assert_eq!(c.password.as_deref(), Some("pw"));
        assert_eq!(c.database, 4);

        // B00T_REDIS_URL beats REDIS_URL.
        apply_redis_env(&[("B00T_REDIS_URL", Some("redis://@top.example:6399"))]);
        let c = RedisConfig::from_env().unwrap();
        assert_eq!(c.host, "top.example");
        assert_eq!(c.port, 6399);
        assert_eq!(c.password, None);

        // Discrete vars when no URL is set.
        apply_redis_env(&[
            ("B00T_REDIS_URL", None),
            ("REDIS_URL", None),
            ("REDIS_HOST", Some("hosty")),
            ("REDIS_PORT", Some("6400")),
            ("REDIS_PASSWORD", Some("hp")),
        ]);
        let c = RedisConfig::from_env().unwrap();
        assert_eq!(c.host, "hosty");
        assert_eq!(c.port, 6400);
        assert_eq!(c.password.as_deref(), Some("hp"));

        // Invalid URL is an error that never quotes the password.
        apply_redis_env(&[
            ("REDIS_HOST", None),
            ("REDIS_PORT", None),
            ("REDIS_PASSWORD", None),
            ("REDIS_URL", Some("gopher://nope")),
        ]);
        let err = format!("{}", RedisConfig::from_env().unwrap_err());
        assert!(err.contains("invalid REDIS_URL"), "got: {err}");

        // Cleanup.
        apply_redis_env(&ALL_VARS);
    }

    #[test]
    fn test_redis_config_from_env_file() {
        let dir = std::env::temp_dir().join(format!("b00t-redis-env-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("redis.env");
        std::fs::write(
            &path,
            "# hive valkey\nREDIS_URL=redis://:filepw@filehost:6381/2\n",
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            // Group/world readable → refused (it holds credentials).
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            apply_redis_env(&[("B00T_REDIS_ENV_FILE", Some(path.to_str().unwrap()))]);
            let err = RedisConfig::from_env().unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("refusing"), "expected refusal, got: {msg}");
            assert!(!msg.contains("filepw"), "error leaked the password!");
            // 0600 → accepted.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let c = RedisConfig::from_env().unwrap();
            assert_eq!(c.host, "filehost");
            assert_eq!(c.port, 6381);
            assert_eq!(c.password.as_deref(), Some("filepw"));
            assert_eq!(c.database, 2);
            // Cleanup.
            apply_redis_env(&[("B00T_REDIS_ENV_FILE", None)]);
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn test_redis_scan_and_hdel_roundtrip() {
        let config = RedisConfig::from_env_or_default();
        let comms = RedisComms::new(config, "test-scan".to_string()).unwrap();
        if !comms.is_available() {
            eprintln!("skipping: no Redis reachable in this environment");
            return;
        }
        let key = "b00t:test:scan:probe";
        comms.setex(key, "v", 60).unwrap();
        let found = comms.scan("b00t:test:scan:*").unwrap();
        assert!(found.iter().any(|k| k == key), "SCAN did not find {key}");
        comms.del(key).unwrap();

        let hash = "b00t:test:scan:hash";
        comms.hset(hash, "f1", "v1").unwrap();
        assert!(comms.hdel(hash, "f1").unwrap());
        assert!(!comms.hdel(hash, "f1").unwrap(), "second HDEL must report nothing removed");
        comms.del(hash).unwrap();
    }

    #[test]
    fn test_agent_message_serialization() {
        let message = AgentMessage::Status {
            agent_id: "test-agent".to_string(),
            status: AgentStatus::Online,
            timestamp: chrono::Utc::now(),
        };

        let json = serde_json::to_string(&message).unwrap();
        let deserialized: AgentMessage = serde_json::from_str(&json).unwrap();

        match deserialized {
            AgentMessage::Status {
                agent_id, status, ..
            } => {
                assert_eq!(agent_id, "test-agent");
                assert!(matches!(status, AgentStatus::Online));
            }
            _ => panic!("Wrong message type"),
        }
    }

    #[test]
    fn test_session_storage_key_generation() {
        let config = RedisConfig::default();
        let storage = RedisSessionStorage::new(config, Some("test".to_string())).unwrap();
        let key = storage.session_key("session123", "counter");
        assert_eq!(key, "test:session123:counter");
    }

    #[test]
    fn test_eval_script_echoes_keys_and_args() {
        let config = RedisConfig::default();
        let comms = RedisComms::new(config, "test-agent".to_string()).unwrap();
        if !comms.is_available() {
            eprintln!("skipping: no Redis reachable in this environment");
            return;
        }
        let result = comms
            .eval_script(
                "return KEYS[1] .. ':' .. ARGV[1]",
                &["k1".to_string()],
                &["a1".to_string()],
            )
            .unwrap();
        assert_eq!(result, "k1:a1");
    }

    // Integration tests require Redis server running
    #[test]
    #[ignore]
    fn test_redis_connection() {
        let config = RedisConfig::default();
        let comms = RedisComms::new(config, "test-agent".to_string()).unwrap();
        assert!(comms.ping().unwrap());
    }
}
