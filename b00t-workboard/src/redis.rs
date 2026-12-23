//! Redis backend for [`WorkBoard`] — Rung 4 bake-off candidate.
//!
//! Dedup is correct-by-construction via Redis's atomic `SET key val NX EX ttl`
//! (put-if-absent-with-expiry): exactly one agent can create the claim key, so
//! exactly one wins a fingerprint — no Lua, no WATCH/MULTI, no consensus. This
//! mirrors the SQLite board's `PRIMARY KEY` guarantee, but the *store* is Redis
//! and there is no separate broker process: every agent talks to Redis directly
//! and Redis's single-threaded executor serialises the claims.
//!
//! 🤓 The client is a hand-rolled **sync RESP** speaker (no async runtime, no
//! `redis` crate) so this backend stays drop-in compatible with the synchronous
//! [`WorkBoard`] trait and adds zero dependencies.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use crate::board::{ClaimResult, NodeInfo};
use crate::WorkBoard;

/// Key namespace so we never collide with other data in a shared Redis.
const NS: &str = "wb";
/// Sentinel value marking a fingerprint as completed (vs. an active lease).
const DONE: &str = "__completed__";

// ── minimal synchronous RESP client ─────────────────────────────────────────

/// One RESP reply value.
#[derive(Debug, Clone, PartialEq)]
pub enum Resp {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Option<String>),
    Array(Option<Vec<Resp>>),
}

impl Resp {
    /// Interpret a bulk-string reply as a string, or `None` for nil.
    fn bulk(&self) -> Option<&str> {
        match self {
            Resp::Bulk(Some(s)) => Some(s),
            _ => None,
        }
    }
    /// Consume the reply and take ownership of a bulk string (for iteration where
    /// the source `Resp` is a temporary that would not outlive a borrow).
    fn take_string(self) -> Option<String> {
        match self {
            Resp::Bulk(Some(s)) => Some(s),
            _ => None,
        }
    }
    fn is_ok(&self) -> bool {
        matches!(self, Resp::Simple(s) if s == "OK" || s == "PONG")
    }
}

/// Read one RESP reply from any buffered reader (generic so it is testable with
/// a `Cursor`, not just a live socket).
fn read_resp<R: BufRead>(r: &mut R) -> Result<Resp> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        bail!("redis: connection closed by peer");
    }
    let line = line.trim_end_matches(['\r', '\n']);
    let mut bytes = line.bytes();
    let tag = bytes.next().context("redis: empty reply line")?;
    let rest = &line[1..];
    match tag {
        b'+' => Ok(Resp::Simple(rest.to_string())),
        b'-' => Ok(Resp::Error(rest.to_string())),
        b':' => Ok(Resp::Int(rest.parse::<i64>()?)),
        b'$' => {
            let len: i64 = rest.parse()?;
            if len < 0 {
                return Ok(Resp::Bulk(None));
            }
            let mut buf = vec![0u8; len as usize + 2]; // +2 trailing CRLF
            r.read_exact(&mut buf)?;
            let s = String::from_utf8(buf[..len as usize].to_vec())
                .context("redis: non-UTF8 bulk reply")?;
            Ok(Resp::Bulk(Some(s)))
        }
        b'*' => {
            let n: i64 = rest.parse()?;
            if n < 0 {
                return Ok(Resp::Array(None));
            }
            let mut items = Vec::with_capacity(n as usize);
            for _ in 0..n {
                items.push(read_resp(r)?);
            }
            Ok(Resp::Array(Some(items)))
        }
        other => bail!("redis: unexpected reply type byte {:?}", other as char),
    }
}

/// A synchronous RESP connection.
pub struct RedisConn {
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
}

impl RedisConn {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> Result<Self> {
        let stream = TcpStream::connect(addr).context("connect redis")?;
        stream.set_nodelay(true)?;
        let read = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(read),
            writer: BufWriter::new(stream),
        })
    }

    /// Send a command (array of bulk strings) and read one reply. Bails on a
    /// RESP error reply; nil/integer/array replies pass through for the caller.
    pub fn cmd(&mut self, args: &[&str]) -> Result<Resp> {
        write!(self.writer, "*{}\r\n", args.len())?;
        for a in args {
            write!(self.writer, "${}\r\n{}\r\n", a.len(), a)?;
        }
        self.writer.flush()?;
        let reply = read_resp(&mut self.reader)?;
        if let Resp::Error(e) = &reply {
            bail!("redis error: {e}");
        }
        Ok(reply)
    }
}

// ── WorkBoard implementation ─────────────────────────────────────────────────

/// A Redis-backed [`WorkBoard`]. Each instance owns one connection; in the race
/// every agent builds its own, and Redis serialises the claims.
pub struct RedisWorkBoard {
    conn: Mutex<RedisConn>,
}

impl RedisWorkBoard {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> Result<Self> {
        let mut c = RedisConn::connect(addr)?;
        // Fail fast if the server is not answering.
        let pong = c.cmd(&["PING"])?;
        if !pong.is_ok() {
            bail!("redis: unexpected PING reply {pong:?}");
        }
        Ok(Self { conn: Mutex::new(c) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RedisConn> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl WorkBoard for RedisWorkBoard {
    fn advertise(&self, node: &NodeInfo) -> Result<()> {
        let caps = serde_json::to_string(&node.caps)?;
        let mut c = self.lock();
        c.cmd(&["HSET", &format!("{NS}:nodes"), &node.id, &caps])?;
        Ok(())
    }

    fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> Result<ClaimResult> {
        let key = format!("{NS}:claim:{fingerprint}");
        let mut c = self.lock();
        // Atomic put-if-absent with lease TTL. The one agent that creates the key
        // wins; everyone else gets nil back.
        let set = c.cmd(&[
            "SET", &key, node, "NX", "EX", &ttl_seconds.to_string(),
        ])?;
        if set.is_ok() {
            return Ok(ClaimResult::Winner);
        }
        // Key already exists: distinguish an active lease from a completed one.
        let existing = c.cmd(&["GET", &key])?.bulk().unwrap_or("").to_string();
        if existing == DONE {
            Ok(ClaimResult::AlreadyCompleted)
        } else {
            Ok(ClaimResult::AlreadyClaimed { node: existing })
        }
    }

    fn heartbeat(&self, fingerprint: &str, node: &str) -> Result<bool> {
        let key = format!("{NS}:claim:{fingerprint}");
        let mut c = self.lock();
        let holder = c.cmd(&["GET", &key])?.bulk().unwrap_or("").to_string();
        if holder != node || holder == DONE {
            return Ok(false);
        }
        // Extend the lease.
        c.cmd(&["EXPIRE", &key, "300"])?;
        Ok(true)
    }

    fn release(&self, fingerprint: &str, node: &str, completed: bool) -> Result<bool> {
        let key = format!("{NS}:claim:{fingerprint}");
        let mut c = self.lock();
        let holder = c.cmd(&["GET", &key])?.bulk().unwrap_or("").to_string();
        if holder != node {
            return Ok(false); // not the holder (or already gone)
        }
        if completed {
            // Mark completed and drop the TTL so latecomers see AlreadyCompleted.
            c.cmd(&["SET", &key, DONE])?;
            c.cmd(&["PERSIST", &key])?;
        } else {
            // Abandoned: remove the key so another agent can pick it up.
            c.cmd(&["DEL", &key])?;
        }
        Ok(true)
    }

    fn match_nodes(&self, required_caps: &[String]) -> Result<Vec<NodeInfo>> {
        let mut c = self.lock();
        let reply = c.cmd(&["HGETALL", &format!("{NS}:nodes")])?;
        let Resp::Array(Some(items)) = reply else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        // HGETALL yields [field, value, field, value, …]; consume each Resp to
        // own its string (the items are temporaries and would not outlive a borrow).
        let mut it = items.into_iter();
        while let Some(f) = it.next() {
            let Some(id) = f.take_string() else { continue };
            let caps_json = it
                .next()
                .and_then(|v| v.take_string())
                .unwrap_or_else(|| "[]".to_string());
            let caps: Vec<String> = serde_json::from_str(&caps_json).unwrap_or_default();
            let superset = required_caps.iter().all(|c| caps.iter().any(|cc| cc == c));
            if superset {
                out.push(NodeInfo { id, caps });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // ── hermetic: RESP parsing (no server needed) ───────────────────────────

    #[test]
    fn parses_simple_and_bulk_and_nil() {
        let mut cur = Cursor::new(b"+OK\r\n$5\r\nhello\r\n$-1\r\n".to_vec());
        assert_eq!(read_resp(&mut cur).unwrap(), Resp::Simple("OK".into()));
        assert_eq!(
            read_resp(&mut cur).unwrap(),
            Resp::Bulk(Some("hello".into()))
        );
        assert_eq!(read_resp(&mut cur).unwrap(), Resp::Bulk(None));
    }

    #[test]
    fn parses_int_and_nested_array() {
        // *2\r\n$1\r\na\r\n:7\r\n  →  ["a", 7]
        let mut cur = Cursor::new(b"*2\r\n$1\r\na\r\n:7\r\n".to_vec());
        match read_resp(&mut cur).unwrap() {
            Resp::Array(Some(v)) => {
                assert_eq!(v.len(), 2);
                assert_eq!(v[0], Resp::Bulk(Some("a".into())));
                assert_eq!(v[1], Resp::Int(7));
            }
            other => panic!("expected array, got {other:?}"),
        }
    }

    #[test]
    fn parses_error_reply() {
        let mut cur = Cursor::new(b"-WRONGTYPE bad\r\n".to_vec());
        assert_eq!(
            read_resp(&mut cur).unwrap(),
            Resp::Error("WRONGTYPE bad".into())
        );
    }

    // ── live integration (skipped unless a Redis is listening) ──────────────

    /// Point at a live Redis via `WB_REDIS_TEST_ADDR`; skip if unset/unreachable.
    fn live() -> Option<RedisWorkBoard> {
        let addr = std::env::var("WB_REDIS_TEST_ADDR").ok()?;
        RedisWorkBoard::connect(addr).ok()
    }

    #[test]
    fn live_concurrent_claim_yields_one_winner() {
        let Some(board) = live() else {
            eprintln!("skip: WB_REDIS_TEST_ADDR unset");
            return;
        };
        board
            .advertise(&NodeInfo { id: "n1".into(), caps: vec!["gguf".into()] })
            .unwrap();
        // Unique per run so repeated invocations don't trip over a prior DONE.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let fp = format!("live-fp-{nanos}");
        let first = board.claim(&fp, "n1", 300).unwrap();
        assert!(matches!(first, ClaimResult::Winner));
        let second = board.claim(&fp, "n2", 300).unwrap();
        assert!(
            matches!(&second, ClaimResult::AlreadyClaimed { node } if node == "n1"),
            "second claimant must lose, got {second:?}"
        );
        board.release(&fp, "n1", true).unwrap();
        let after = board.claim(&fp, "n2", 300).unwrap();
        assert!(matches!(after, ClaimResult::AlreadyCompleted));
    }
}