//! Chat transport backends — local Unix socket + real NATS via async-nats.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use async_nats::ConnectOptions;
use futures::StreamExt;
use tracing::{debug, info, warn};

// 🤓 `tokio::net::UnixStream` is #[cfg(unix)]-gated upstream — this crate
// previously imported it unconditionally, which never actually compiled on
// Windows. `LocalSocketTransport::send` does real socket I/O over it (no
// meaningful placeholder value like agent_manager.rs's optional listener),
// so it gets a `#[cfg(not(unix))]` twin that returns a runtime `ChatError`
// instead. `ChatTransportKind::Nats` remains fully functional on all
// platforms — only the `LocalSocket` path is affected.
#[cfg(unix)]
use tokio::{fs, io::AsyncWriteExt, net::UnixStream, time::timeout};

use crate::{
    error::{ChatError, ChatResult},
    mesh::{MeshFrame, channel_subject},
    message::{ChatMessage, NotificationMessage, TaskMessage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatTransportKind {
    LocalSocket,
    Nats,
}

impl ChatTransportKind {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "local" | "local-socket" | "socket" | "pipe" => Some(Self::LocalSocket),
            "nats" => Some(Self::Nats),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatTransportConfig {
    pub kind: ChatTransportKind,
    pub socket_path: Option<PathBuf>,
    pub nats_url: Option<String>,
    pub nats_user: Option<String>,
    pub nats_password: Option<String>,
}

impl Default for ChatTransportConfig {
    fn default() -> Self {
        Self {
            kind: ChatTransportKind::LocalSocket,
            socket_path: None,
            nats_url: None,
            nats_user: None,
            nats_password: None,
        }
    }
}

impl ChatTransportConfig {
    pub fn nats(
        url: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            kind: ChatTransportKind::Nats,
            socket_path: None,
            nats_url: Some(url.into()),
            nats_user: Some(user.into()),
            nats_password: Some(password.into()),
        }
    }

    pub fn resolve_nats_url(&self) -> String {
        self.nats_url
            .clone()
            .or_else(|| std::env::var("NATS_URL").ok())
            .unwrap_or_else(|| "nats://localhost:4222".to_string())
    }
}

#[derive(Debug, Clone)]
pub enum ChatTransport {
    Local(LocalSocketTransport),
    Nats(RealNatsTransport),
}

impl ChatTransport {
    pub fn from_config(config: ChatTransportConfig) -> ChatResult<Self> {
        match config.kind {
            ChatTransportKind::LocalSocket => {
                Ok(Self::Local(LocalSocketTransport::new(config.socket_path)?))
            }
            ChatTransportKind::Nats => {
                let url = config.resolve_nats_url();
                // No hardcoded credential fallback — anonymous NATS connections are valid
                // (e.g. local dev servers with no auth configured). B00T_HIVE_NATS_USER/
                // B00T_HIVE_NATS_PASSWORD is the common hive-wide credential convention.
                let user = config
                    .nats_user
                    .or_else(|| std::env::var("B00T_HIVE_NATS_USER").ok());
                let password = config
                    .nats_password
                    .or_else(|| std::env::var("B00T_HIVE_NATS_PASSWORD").ok());
                Ok(Self::Nats(RealNatsTransport::new(url, user, password)))
            }
        }
    }

    pub async fn send(&self, message: &ChatMessage) -> ChatResult<()> {
        match self {
            ChatTransport::Local(t) => t.send(message).await,
            ChatTransport::Nats(t) => t.send(message).await,
        }
    }

    pub async fn send_task(&self, task: &TaskMessage) -> ChatResult<()> {
        match self {
            ChatTransport::Nats(t) => t.send_task(task).await,
            ChatTransport::Local(_) => Err(ChatError::Other(
                "task dispatch requires NATS transport".into(),
            )),
        }
    }

    pub async fn subscribe_tasks(
        &self,
        agent_id: &str,
    ) -> ChatResult<tokio::sync::mpsc::UnboundedReceiver<TaskMessage>> {
        match self {
            ChatTransport::Nats(t) => t.subscribe_tasks(agent_id).await,
            ChatTransport::Local(_) => Err(ChatError::Other(
                "task subscription requires NATS transport".into(),
            )),
        }
    }

    pub async fn publish_notification(&self, notification: &NotificationMessage) -> ChatResult<()> {
        match self {
            ChatTransport::Nats(t) => t.publish_notification(notification).await,
            ChatTransport::Local(_) => Err(ChatError::Other(
                "notification publish requires NATS transport".into(),
            )),
        }
    }

    pub async fn subscribe_notifications(
        &self,
        wildcard: &str,
    ) -> ChatResult<tokio::sync::mpsc::UnboundedReceiver<NotificationMessage>> {
        match self {
            ChatTransport::Nats(t) => t.subscribe_notifications(wildcard).await,
            ChatTransport::Local(_) => Err(ChatError::Other(
                "notification subscribe requires NATS transport".into(),
            )),
        }
    }

    /// Low-level publish: send raw bytes to a NATS subject.
    pub async fn send_raw(&self, subject: &str, payload: &[u8]) -> ChatResult<()> {
        match self {
            ChatTransport::Nats(t) => t.send_raw(subject, payload).await,
            ChatTransport::Local(_) => {
                Err(ChatError::Other("send_raw requires NATS transport".into()))
            }
        }
    }

    /// Escape hatch to the underlying `async_nats::Client` for callers that
    /// need patterns this wrapper doesn't cover yet (e.g. request-reply
    /// servers — see #716's `store serve --nats`). Prefer the typed
    /// send/subscribe helpers above where they fit.
    pub async fn raw_nats_client(&self) -> ChatResult<async_nats::Client> {
        match self {
            ChatTransport::Nats(t) => t.client().await,
            ChatTransport::Local(_) => Err(ChatError::Other(
                "raw_nats_client requires NATS transport".into(),
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalSocketTransport {
    socket_path: PathBuf,
}

impl LocalSocketTransport {
    pub fn new(path_override: Option<PathBuf>) -> ChatResult<Self> {
        let socket_path = if let Some(path) = path_override {
            path
        } else {
            default_socket_path()?
        };
        Ok(Self { socket_path })
    }

    #[cfg(unix)]
    async fn ensure_parent_dir(path: &Path) -> ChatResult<()> {
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).await?;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub async fn send(&self, message: &ChatMessage) -> ChatResult<()> {
        Self::ensure_parent_dir(&self.socket_path).await?;
        let payload = serde_json::to_vec(message)?;
        let connect_future = UnixStream::connect(&self.socket_path);
        let stream = match timeout(Duration::from_secs(1), connect_future).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => {
                warn!("local chat socket unavailable: {}", e);
                return Err(ChatError::NotConnected);
            }
            Err(_) => {
                warn!("local chat socket connection timed out");
                return Err(ChatError::NotConnected);
            }
        };
        let mut stream = stream;
        stream.write_all(&payload).await?;
        stream.write_all(b"\n").await?;
        stream.flush().await?;
        Ok(())
    }

    /// Non-unix twin: no Unix-domain-socket equivalent exists on this
    /// platform, so sending over the local socket transport fails at
    /// runtime rather than at compile time. Use `ChatTransportKind::Nats`
    /// for cross-platform chat delivery.
    #[cfg(not(unix))]
    pub async fn send(&self, _message: &ChatMessage) -> ChatResult<()> {
        Err(ChatError::Other(
            "local Unix-socket chat transport is not supported on this platform; use NATS transport instead"
                .to_string(),
        ))
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

#[derive(Debug, Clone)]
pub struct RealNatsTransport {
    url: String,
    user: Option<String>,
    password: Option<String>,
    client: std::sync::Arc<tokio::sync::RwLock<Option<async_nats::Client>>>,
    max_reconnect_attempts: u32,
    reconnect_delay_ms: u64,
}

impl RealNatsTransport {
    pub fn new(url: String, user: Option<String>, password: Option<String>) -> Self {
        Self {
            url,
            user,
            password,
            client: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
            max_reconnect_attempts: 3,
            reconnect_delay_ms: 1000,
        }
    }

    /// Public accessor for the underlying connected `async_nats::Client`,
    /// reusing the same connect/reconnect machinery as the typed helpers.
    pub async fn client(&self) -> ChatResult<async_nats::Client> {
        self.ensure_connected().await
    }

    async fn ensure_connected(&self) -> ChatResult<async_nats::Client> {
        {
            let guard = self.client.read().await;
            if let Some(ref client) = *guard {
                match tokio::time::timeout(std::time::Duration::from_secs(1), client.flush()).await
                {
                    Ok(Ok(())) => return Ok(client.clone()),
                    _ => {
                        warn!("NATS connection lost, reconnecting...");
                        drop(guard);
                        let mut write = self.client.write().await;
                        *write = None;
                    }
                }
            }
        }

        let mut last_err = String::new();
        for attempt in 0..=self.max_reconnect_attempts {
            let opts = match (&self.user, &self.password) {
                (Some(u), Some(p)) => ConnectOptions::new().user_and_password(u.clone(), p.clone()),
                _ => ConnectOptions::new(),
            };
            match opts.connect(&self.url).await {
                Ok(client) => {
                    info!("NATS reconnected to {} (attempt {})", self.url, attempt + 1);
                    let mut guard = self.client.write().await;
                    *guard = Some(client.clone());

                    let client_for_heartbeat = client.clone();
                    let client_arc = self.client.clone();
                    tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                            if let Err(_) = tokio::time::timeout(
                                std::time::Duration::from_secs(2),
                                client_for_heartbeat.flush(),
                            )
                            .await
                            {
                                warn!("NATS heartbeat failed, marking connection stale");
                                let mut write = client_arc.write().await;
                                *write = None;
                                break;
                            }
                        }
                    });

                    return Ok(client);
                }
                Err(e) => {
                    warn!("NATS reconnect attempt {} failed: {}", attempt + 1, e);
                    last_err = e.to_string();
                    if attempt < self.max_reconnect_attempts {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            self.reconnect_delay_ms,
                        ))
                        .await;
                    }
                }
            }
        }

        Err(ChatError::Other(format!(
            "NATS connect failed ({}): {}",
            self.url, last_err
        )))
    }

    fn chat_subject(msg: &ChatMessage) -> String {
        format!("b00t.chat.{}.{}", msg.channel, msg.sender)
    }

    /// `client.flush()`, bounded the same way every other flush in this file
    /// already is (`ensure_connected`'s liveness probe: 1s; the reconnect
    /// heartbeat: 2s) so a degraded connection fails fast instead of hanging
    /// a foreground CLI command indefinitely.
    async fn flush_with_timeout(client: &async_nats::Client) -> ChatResult<()> {
        tokio::time::timeout(std::time::Duration::from_secs(1), client.flush())
            .await
            .map_err(|_| ChatError::Other("NATS flush timed out after 1s".to_string()))?
            .map_err(|e| ChatError::Other(format!("NATS flush failed: {}", e)))
    }

    async fn send(&self, message: &ChatMessage) -> ChatResult<()> {
        let client = self.ensure_connected().await?;
        let subject = Self::chat_subject(message);
        let payload = serde_json::to_vec(message)?;
        client
            .publish(subject.clone(), payload.into())
            .await
            .map_err(|e| ChatError::Other(format!("NATS publish failed: {}", e)))?;
        // Also post it on the hive mesh channel of the same name. Mesh listeners (`b00t-comms join`, the
        // Claude Code channel, the Hermes relay) read only `b00t.hive.mesh.*`, and nothing in this repo
        // subscribes to `b00t.chat.*`, so before this `chat send --transport nats` reached nobody.
        let frame = serde_json::to_vec(&MeshFrame::Broadcast {
            channel: message.channel.clone(),
            message: message.clone(),
        })?;
        client
            .publish(channel_subject(&message.channel), frame.into())
            .await
            .map_err(|e| ChatError::Other(format!("NATS mesh publish failed: {}", e)))?;
        // publish() only enqueues the frame on the client's internal write
        // buffer; a short-lived CLI process can exit (dropping the runtime)
        // before that buffer is ever flushed to the socket, so the message
        // never actually reaches the server despite Ok(()) being returned.
        // Flush explicitly so send() only succeeds once the server has it.
        Self::flush_with_timeout(&client).await?;
        debug!("NATS published to {}", subject);
        Ok(())
    }

    async fn send_task(&self, task: &TaskMessage) -> ChatResult<()> {
        let client = self.ensure_connected().await?;
        let subject = task.subject();
        let payload = serde_json::to_vec(task)?;
        client
            .publish(subject.clone(), payload.into())
            .await
            .map_err(|e| ChatError::Other(format!("NATS task publish failed: {}", e)))?;
        Self::flush_with_timeout(&client).await?;
        info!(
            "Task {} dispatched to {} via NATS",
            task.task_id, task.to_agent
        );
        Ok(())
    }

    async fn subscribe_tasks(
        &self,
        agent_id: &str,
    ) -> ChatResult<tokio::sync::mpsc::UnboundedReceiver<TaskMessage>> {
        let client = self.ensure_connected().await?;
        let subject = TaskMessage::agent_subject(agent_id);
        let mut subscriber = client
            .subscribe(subject.clone())
            .await
            .map_err(|e| ChatError::Other(format!("NATS task subscribe failed: {}", e)))?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(msg) = subscriber.next().await {
                match serde_json::from_slice::<TaskMessage>(&msg.payload) {
                    Ok(task) => {
                        if tx.send(task).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        warn!("NATS task deserialize failed: {}", e);
                    }
                }
            }
        });
        info!("Subscribed to NATS tasks on {}", subject);
        Ok(rx)
    }

    // Note: also used by long-lived callers (e.g. bridge.rs's notification_loop
    // forwarding a child process's stdout line-by-line) where the old buffered
    // publish() was a throughput advantage (many messages coalesced into fewer
    // socket flushes). The added flush is a local TCP-buffer flush, not a
    // server-ACK round-trip, so the per-message cost is expected to be small —
    // but if a hot loop's notification volume ever grows enough for this to
    // matter, split into a fire-and-forget variant for that caller rather than
    // removing the flush here (this method's correctness for one-shot callers
    // like `chat send` depends on it).
    async fn publish_notification(&self, notification: &NotificationMessage) -> ChatResult<()> {
        let client = self.ensure_connected().await?;
        let subject = notification.subject();
        let payload = serde_json::to_vec(notification)?;
        client
            .publish(subject.clone(), payload.into())
            .await
            .map_err(|e| ChatError::Other(format!("NATS notify publish failed: {}", e)))?;
        Self::flush_with_timeout(&client).await?;
        debug!("NATS notification published to {}", subject);
        Ok(())
    }

    async fn subscribe_notifications(
        &self,
        wildcard: &str,
    ) -> ChatResult<tokio::sync::mpsc::UnboundedReceiver<NotificationMessage>> {
        let client = self.ensure_connected().await?;
        let mut subscriber = client
            .subscribe(wildcard.to_string())
            .await
            .map_err(|e| ChatError::Other(format!("NATS notify subscribe failed: {}", e)))?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(msg) = subscriber.next().await {
                match serde_json::from_slice::<NotificationMessage>(&msg.payload) {
                    Ok(notification) => {
                        if tx.send(notification).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        warn!("NATS notification deserialize failed: {}", e);
                    }
                }
            }
        });
        info!("Subscribed to NATS notifications on {}", wildcard);
        Ok(rx)
    }

    async fn send_raw(&self, subject: &str, payload: &[u8]) -> ChatResult<()> {
        let client = self.ensure_connected().await?;
        client
            .publish(subject.to_string(), payload.to_vec().into())
            .await
            .map_err(|e| ChatError::Other(format!("NATS raw publish failed: {}", e)))?;
        Self::flush_with_timeout(&client).await?;
        debug!("NATS raw published to {}", subject);
        Ok(())
    }
}

pub fn default_socket_path() -> ChatResult<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| ChatError::InvalidSocketPath("unable to resolve home directory".into()))?;
    Ok(home.join(".b00t/chat.channel.socket"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_nats_url_defaults() {
        let cfg = ChatTransportConfig::default();
        assert!(cfg.resolve_nats_url().starts_with("nats://"));
    }

    #[test]
    fn test_task_subject_routing() {
        let task = TaskMessage::new(
            "deploy",
            "orchestrator",
            "worker-7",
            serde_json::json!({"v": "v2"}),
        );
        assert_eq!(task.subject(), "b00t.tasks.worker-7");
        assert_eq!(
            TaskMessage::agent_subject("worker-7"),
            "b00t.tasks.worker-7"
        );
        assert_eq!(TaskMessage::broadcast_subject(), "b00t.tasks.*");
    }

    #[test]
    fn test_notification_subject_convention() {
        let n =
            NotificationMessage::new("gmail", "new_email", serde_json::json!({"from": "a@b.com"}));
        assert_eq!(n.subject(), "b00t.notify.gmail.new_email");
        assert_eq!(NotificationMessage::wildcard_subject(), "b00t.notify.>");
        assert_eq!(
            NotificationMessage::source_wildcard("files"),
            "b00t.notify.files.>"
        );
    }

    #[tokio::test]
    async fn test_local_send_stale_socket_returns_not_connected() {
        let transport =
            LocalSocketTransport::new(Some(PathBuf::from("/tmp/b00t_no_such_socket_xyz.sock")))
                .unwrap();
        let msg = ChatMessage::new("test", "tester", "hello");
        assert!(matches!(
            transport.send(&msg).await,
            Err(ChatError::NotConnected) | Err(ChatError::Io(_))
        ));
    }

    #[tokio::test]
    async fn test_local_send_existing_file_not_socket_returns_error() {
        let tmp = std::env::temp_dir().join("b00t_chat_test_not_a_socket.txt");
        std::fs::write(&tmp, b"not a socket").unwrap();
        let transport = LocalSocketTransport::new(Some(tmp.clone())).unwrap();
        let msg = ChatMessage::new("test", "tester", "hello");
        assert!(transport.send(&msg).await.is_err());
        let _ = std::fs::remove_file(tmp);
    }
}
