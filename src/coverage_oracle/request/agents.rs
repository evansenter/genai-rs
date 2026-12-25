//! Fully populated agent and agent template bodies.

use serde_json::Value;

use super::bodies::{environment_specs, to_value};
use super::content::tools;
use crate::agents::{
    Agent, AgentTemplateRef, AgentTemplateUpdate, AgentUpdate, CreateAgentTemplateRequest,
};
use crate::environments::EnvironmentSpec;
use crate::request::{AgentConfig, AntigravityConfig};
use crate::tools::Tool;

fn agent_config() -> Option<AgentConfig> {
    Some(AntigravityConfig::fully_populated().into())
}

/// One of each tool type an agent takes.
fn agent_tools() -> Option<Vec<Tool>> {
    Some(vec![
        tools().remove(0),
        Tool::CodeExecution {
            extra: serde_json::Map::new(),
        },
        Tool::UrlContext {
            extra: serde_json::Map::new(),
        },
        tools().remove(1),
        tools().remove(6),
    ])
}

/// A template takes an environment's definition, never an ID.
fn environment_definitions() -> Vec<EnvironmentSpec> {
    environment_specs()
        .into_iter()
        .filter(|spec| matches!(spec, EnvironmentSpec::Remote(_)))
        .collect()
}

/// Every field at once, though the API refuses some together (`template`
/// beside `base_agent`): the check is of the keys.
pub(super) fn agents() -> Vec<Value> {
    environment_specs()
        .into_iter()
        .map(|environment| {
            to_value(&Agent {
                id: Some("my-agent".into()),
                base_agent: Some(crate::DEFAULT_ANTIGRAVITY_AGENT.into()),
                agent_config: agent_config(),
                system_instruction: Some("be brief".into()),
                description: Some("d".into()),
                tools: agent_tools(),
                base_environment: Some(environment.clone()),
                environment: Some(environment),
                environment_id: Some("e".into()),
                template: Some(AgentTemplateRef::pinned("t", 1)),
                extra: serde_json::Map::new(),
            })
        })
        .collect()
}

pub(super) fn agent_updates() -> Vec<Value> {
    environment_specs()
        .into_iter()
        .map(|base_environment| {
            to_value(&AgentUpdate {
                template: Some(AgentTemplateRef::latest("t")),
                base_agent: Some(crate::DEFAULT_ANTIGRAVITY_AGENT.into()),
                agent_config: agent_config(),
                system_instruction: Some("be brief".into()),
                description: Some("d".into()),
                tools: agent_tools(),
                base_environment: Some(base_environment),
                update_mask: Some("tools".into()),
                extra: serde_json::Map::new(),
            })
        })
        .collect()
}

pub(super) fn agent_template_requests() -> Vec<Value> {
    environment_definitions()
        .into_iter()
        .map(|environment| {
            to_value(&CreateAgentTemplateRequest {
                id: Some("t".into()),
                base_agent: Some(crate::DEFAULT_ANTIGRAVITY_AGENT.into()),
                from_agent: Some("my-agent".into()),
                agent_config: agent_config(),
                system_instruction: Some("be brief".into()),
                description: Some("d".into()),
                tools: agent_tools(),
                environment: Some(environment),
                extra: serde_json::Map::new(),
            })
        })
        .collect()
}

pub(super) fn agent_template_updates() -> Vec<Value> {
    environment_definitions()
        .into_iter()
        .map(|environment| {
            to_value(&AgentTemplateUpdate {
                base_agent: Some(crate::DEFAULT_ANTIGRAVITY_AGENT.into()),
                agent_config: agent_config(),
                system_instruction: Some("be brief".into()),
                description: Some("d".into()),
                tools: agent_tools(),
                environment: Some(environment),
                update_mask: Some("tools".into()),
                extra: serde_json::Map::new(),
            })
        })
        .collect()
}
