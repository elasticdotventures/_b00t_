//! Server assembly — standard A2A bindings over the [`HiveExecutor`].
//!
//! Mirrors the official SDK's server shape: `DefaultRequestHandler` runs the
//! executor and keeps tasks in the store; `jsonrpc_router` / `rest_router`
//! serve the two standard bindings; `agent_card_router` serves the card at
//! `/.well-known/agent-card.json`. No custom routes.

use std::sync::Arc;

use a2a::AgentCard;
use a2a_server::{
    agent_card::agent_card_router,
    jsonrpc::jsonrpc_router,
    rest::rest_router,
    DefaultRequestHandler, InMemoryTaskStore, StaticAgentCard,
};
use a2a_server::AgentExecutor;

/// Build the axum application serving one agent: card + JSON-RPC + REST.
pub fn build_router<E: AgentExecutor>(card: AgentCard, executor: E) -> axum::Router {
    let handler = Arc::new(DefaultRequestHandler::new(
        executor,
        InMemoryTaskStore::new(),
    ));
    let card = Arc::new(StaticAgentCard::new(card));

    axum::Router::new()
        .nest("/jsonrpc", jsonrpc_router(handler.clone()))
        .nest("/rest", rest_router(handler))
        .merge(agent_card_router(card))
}

/// Bind `addr` and serve the app until the process dies.
pub async fn serve(addr: std::net::SocketAddr, app: axum::Router) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing_info_bound(listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}

fn tracing_info_bound(addr: std::net::SocketAddr) {
    // Kept trivial on purpose: the binary prints its own banner; no tracing
    // dependency in the library surface.
    eprintln!("b00t-a2a serving on {addr}");
}