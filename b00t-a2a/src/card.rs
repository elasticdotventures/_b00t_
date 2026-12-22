//! Hive AgentCard builder — the b00t node's standard A2A discovery document.
//!
//! The card is 100% standard `a2a::AgentCard`; b00t-specific extras (hive
//! role, node hardware, reputation hooks) ride the standard extension
//! mechanism: `capabilities.extensions` with a b00t extension URI and a
//! `params` map. No non-standard wire fields — an external A2A client can
//! read the card and ignore the extension; a b00t client can use it.

use a2a::{
    AgentCapabilities, AgentCard, AgentExtension, AgentInterface, AgentSkill,
    TRANSPORT_PROTOCOL_HTTP_JSON, TRANSPORT_PROTOCOL_JSONRPC,
};
use serde_json::Value;

/// URI naming the b00t hive extension (membership + dedup semantics).
/// Registered here, not in any registry: the card itself declares it.
pub const HIVE_EXTENSION_URI: &str = "https://b00t.promptexecution.com/ext/hive-v1";

/// One advertised skill (maps 1:1 to the standard `AgentSkill`).
#[derive(Debug, Clone)]
pub struct HiveSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
}

/// Hive extras carried in the extension's `params` (role, tier, hardware…).
#[derive(Debug, Clone, Default)]
pub struct HiveExtras {
    pub role: Option<String>,
    pub tier: Option<String>,
    pub hardware: Option<String>,
}

impl HiveExtras {
    fn to_params(&self) -> std::collections::HashMap<String, Value> {
        let mut params = std::collections::HashMap::new();
        if let Some(role) = &self.role {
            params.insert("role".to_string(), Value::String(role.clone()));
        }
        if let Some(tier) = &self.tier {
            params.insert("tier".to_string(), Value::String(tier.clone()));
        }
        if let Some(hardware) = &self.hardware {
            params.insert("hardware".to_string(), Value::String(hardware.clone()));
        }
        params
    }
}

/// Build the standard AgentCard for a hive node.
///
/// `base_url` is where the agent is reachable (e.g. `http://100.65.187.40:7878`
/// on the tailnet); JSON-RPC and REST interfaces are advertised under it,
/// matching the server's route mounts.
pub fn build_card(
    name: &str,
    description: &str,
    base_url: &str,
    skills: Vec<HiveSkill>,
    extras: HiveExtras,
) -> AgentCard {
    AgentCard {
        name: name.to_string(),
        description: description.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        supported_interfaces: vec![
            AgentInterface::new(
                format!("{base_url}/jsonrpc"),
                TRANSPORT_PROTOCOL_JSONRPC,
            ),
            AgentInterface::new(format!("{base_url}/rest"), TRANSPORT_PROTOCOL_HTTP_JSON),
        ],
        capabilities: AgentCapabilities {
            streaming: Some(true),
            push_notifications: Some(false),
            extensions: Some(vec![AgentExtension {
                uri: HIVE_EXTENSION_URI.to_string(),
                description: Some(
                    "b00t hive extension: gossip membership + claim/dedup coordination".to_string(),
                ),
                required: Some(false),
                params: Some(extras.to_params()),
            }]),
            extended_agent_card: None,
        },
        skills: skills
            .into_iter()
            .map(|s| AgentSkill {
                id: s.id,
                name: s.name,
                description: s.description,
                tags: s.tags,
                examples: None,
                input_modes: None,
                output_modes: None,
                security_requirements: None,
            })
            .collect(),
        default_input_modes: vec!["text/plain".to_string()],
        default_output_modes: vec!["text/plain".to_string()],
        provider: None,
        documentation_url: None,
        icon_url: None,
        security_schemes: None,
        security_requirements: None,
        signatures: None,
    }
}