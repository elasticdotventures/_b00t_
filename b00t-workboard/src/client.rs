//! Remote work-board client: a thin [`WorkBoard`] implementation that forwards
//! each primitive to the central [`crate::server`] over TCP.
//!
//! Agents on every node hold one of these; the server owns the single-writer
//! [`Board`], so claims serialise network-wide and dedup stays correct.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Result, bail};

use crate::board::{ClaimResult, NodeInfo};
use crate::protocol::{Op, Request, Response};
use crate::WorkBoard;

struct Conn {
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
}

/// A client bound to one central server connection.
pub struct BoardClient {
    inner: Mutex<Conn>,
}

impl BoardClient {
    /// Connect to a work-board server at `addr`.
    pub fn connect<A: ToSocketAddrs>(addr: A) -> Result<Self> {
        let stream = TcpStream::connect(addr)?;
        stream.set_nodelay(true)?;
        let read = stream.try_clone()?;
        Ok(Self {
            inner: Mutex::new(Conn {
                reader: BufReader::new(read),
                writer: BufWriter::new(stream),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Conn> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Send one request, await one response.
    fn call(&self, req: &Request) -> Result<Response> {
        let mut conn = self.lock();
        serde_json::to_writer(&mut conn.writer, req)?;
        conn.writer.write_all(b"\n")?;
        conn.writer.flush()?;
        let mut line = String::new();
        let read = conn.reader.read_line(&mut line)?;
        if read == 0 {
            bail!("workboard server closed the connection");
        }
        let resp: Response = serde_json::from_str(line.trim())?;
        Ok(resp)
    }

    fn ensure_ok(&self, resp: Response) -> Result<Response> {
        if resp.ok {
            Ok(resp)
        } else {
            bail!("workboard error: {}", resp.error.unwrap_or_default())
        }
    }
}

impl WorkBoard for BoardClient {
    fn advertise(&self, node: &NodeInfo) -> Result<()> {
        let req = Request {
            op: Op::Advertise,
            id: Some(node.id.clone()),
            caps: Some(node.caps.clone()),
            ..Default::default()
        };
        let resp = self.call(&req)?;
        self.ensure_ok(resp)?;
        Ok(())
    }

    fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> Result<ClaimResult> {
        let req = Request {
            op: Op::Claim,
            fingerprint: Some(fingerprint.to_string()),
            node: Some(node.to_string()),
            ttl: Some(ttl_seconds),
            ..Default::default()
        };
        let resp = self.ensure_ok(self.call(&req)?)?;
        match resp.claim {
            Some(outcome) => Ok(outcome.into()),
            None => bail!("unexpected claim response: {resp:?}"),
        }
    }

    fn heartbeat(&self, fingerprint: &str, node: &str) -> Result<bool> {
        let req = Request {
            op: Op::Heartbeat,
            fingerprint: Some(fingerprint.to_string()),
            node: Some(node.to_string()),
            ..Default::default()
        };
        let resp = self.ensure_ok(self.call(&req)?)?;
        match resp.boolean {
            Some(b) => Ok(b),
            None => bail!("unexpected heartbeat response: {resp:?}"),
        }
    }

    fn release(&self, fingerprint: &str, node: &str, completed: bool) -> Result<bool> {
        let req = Request {
            op: Op::Release,
            fingerprint: Some(fingerprint.to_string()),
            node: Some(node.to_string()),
            completed: Some(completed),
            ..Default::default()
        };
        let resp = self.ensure_ok(self.call(&req)?)?;
        match resp.boolean {
            Some(b) => Ok(b),
            None => bail!("unexpected release response: {resp:?}"),
        }
    }

    fn match_nodes(&self, required_caps: &[String]) -> Result<Vec<NodeInfo>> {
        let req = Request {
            op: Op::Match,
            caps: Some(required_caps.to_vec()),
            ..Default::default()
        };
        let resp = self.ensure_ok(self.call(&req)?)?;
        match resp.nodes {
            Some(nodes) => Ok(nodes),
            None => bail!("unexpected match response: {resp:?}"),
        }
    }
}