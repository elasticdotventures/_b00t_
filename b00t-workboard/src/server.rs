//! Central work-board server: hosts a single-writer [`Board`] and serves the
//! primitives over newline-delimited JSON TCP.
//!
//! 🤓 This is the "tiny central broker" candidate from the bake-off table. It
//! preserves the load-bearing invariant — **one writer owns the SQLite board,
//! so dedup is correct by construction even across machines.** Clients are thin;
//! all coordination logic lives here.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::board::{Board, NodeInfo};
use crate::protocol::{ClaimOutcome, Op, Request, Response};

pub struct Server {
    board: Arc<Board>,
    listener: TcpListener,
}

impl Server {
    /// Bind a server hosting `board` on `addr`.
    pub fn bind<A: ToSocketAddrs>(board: Board, addr: A) -> Result<Self> {
        let listener = TcpListener::bind(addr).context("bind workboard server")?;
        Ok(Self { board: Arc::new(board), listener })
    }

    /// The actual bound address (useful when binding to port 0).
    pub fn local_addr(&self) -> Result<std::net::SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// Run the accept loop (blocks). Each connection gets a thread.
    pub fn run(self) -> Result<()> {
        for stream in self.listener.incoming() {
            let stream = stream.context("accept")?;
            let board = Arc::clone(&self.board);
            std::thread::spawn(move || {
                if let Err(e) = handle_conn(stream, board) {
                    eprintln!("workboard conn error: {e}");
                }
            });
        }
        Ok(())
    }

    /// Run the accept loop on a background thread; returns a join handle.
    pub fn spawn(self) -> Result<std::thread::JoinHandle<()>> {
        let handle = std::thread::spawn(move || {
            if let Err(e) = self.run() {
                eprintln!("workboard server error: {e}");
            }
        });
        Ok(handle)
    }
}

fn handle_conn(stream: TcpStream, board: Arc<Board>) -> Result<()> {
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = BufWriter::new(stream);
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break; // client closed
        }
        let response = match serde_json::from_str::<Request>(line.trim()) {
            Ok(req) => dispatch(&board, &req),
            Err(e) => Response::err(format!("bad request: {e}")),
        };
        serde_json::to_writer(&mut writer, &response)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    Ok(())
}

fn dispatch(board: &Board, req: &Request) -> Response {
    match req.op {
        Op::Advertise => {
            let id = req.id.clone().unwrap_or_default();
            let caps = req.caps.clone().unwrap_or_default();
            match board.advertise(&NodeInfo { id, caps }) {
                Ok(()) => Response::ack(),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Op::Claim => {
            let fp = match req.fingerprint.clone() {
                Some(f) => f,
                None => return Response::err("claim: missing fingerprint"),
            };
            let node = match req.node.clone() {
                Some(n) => n,
                None => return Response::err("claim: missing node"),
            };
            let ttl = req.ttl.unwrap_or(300);
            match board.claim(&fp, &node, ttl) {
                Ok(c) => Response::claim(ClaimOutcome::from(&c)),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Op::Heartbeat => {
            let (fp, node) = match (req.fingerprint.clone(), req.node.clone()) {
                (Some(f), Some(n)) => (f, n),
                _ => return Response::err("heartbeat: missing fingerprint/node"),
            };
            match board.heartbeat(&fp, &node) {
                Ok(b) => Response::boolean(b),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Op::Release => {
            let (fp, node) = match (req.fingerprint.clone(), req.node.clone()) {
                (Some(f), Some(n)) => (f, n),
                _ => return Response::err("release: missing fingerprint/node"),
            };
            let completed = req.completed.unwrap_or(true);
            match board.release(&fp, &node, completed) {
                Ok(b) => Response::boolean(b),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Op::Match => {
            let caps = req.caps.clone().unwrap_or_default();
            match board.match_nodes(&caps) {
                Ok(nodes) => Response::nodes(nodes),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Op::Nodes => match board.nodes() {
            Ok(nodes) => Response::nodes(nodes),
            Err(e) => Response::err(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ClaimOutcome;

    /// Spin up a server on an ephemeral port and exercise one op end-to-end.
    #[test]
    fn server_serves_claim_over_tcp() {
        let board = Board::open_in_memory().unwrap();
        let server = Server::bind(board, "127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        // 🤓 The accept loop runs for the process lifetime; we deliberately do
        // NOT join it (that would block forever). The leaked thread is reaped
        // when the test process exits. Real `serve` runs the same way.
        let _server_handle = server.spawn().unwrap();

        // Client: one connection, a few requests.
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_nodelay(true).unwrap();
        let mut writer = BufWriter::new(stream.try_clone().unwrap());
        let mut reader = BufReader::new(stream);

        // advertise
        serde_json::to_writer(
            &mut writer,
            &Request { op: Op::Advertise, id: Some("n1".into()), caps: Some(vec!["gguf".into()]), ..Default::default() },
        )
        .unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(line.trim()).unwrap();
        assert!(resp.ok);

        // claim → winner
        serde_json::to_writer(
            &mut writer,
            &Request { op: Op::Claim, fingerprint: Some("fp".into()), node: Some("n1".into()), ttl: Some(300), ..Default::default() },
        )
        .unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(line.trim()).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.claim, Some(ClaimOutcome::Winner));

        // claim again (different "node") → already claimed
        serde_json::to_writer(
            &mut writer,
            &Request { op: Op::Claim, fingerprint: Some("fp".into()), node: Some("n2".into()), ttl: Some(300), ..Default::default() },
        )
        .unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: Response = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(
            resp.claim,
            Some(ClaimOutcome::AlreadyClaimed { node: "n1".into() })
        );

        drop(writer);
        // Deliberately NOT joining `_server_handle`: the accept loop runs for the
        // process lifetime. It is reaped when the test process exits.
    }
}