//! HTTP endpoints for the `/v1beta/agents` resource and its templates.
//!
//! All requests send the same `Api-Revision` header as the Interactions API:
//! the agents resource is part of the revisioned Interactions surface
//! (the generated google-genai bindings apply the revision header globally).

use super::common::{NO_BODY, path_segment, require_id, send_and_read, with_paging, with_query};
use super::context::HttpContext;
use super::error_helpers::deserialize_with_context;
use crate::agents::{
    Agent, AgentListResponse, AgentTemplate, AgentTemplateListResponse, AgentTemplateRef,
    AgentTemplateUpdate, AgentUpdate, CreateAgentTemplateRequest,
};
use crate::errors::GenaiError;

fn agents_url(ctx: &HttpContext) -> String {
    ctx.api_url("agents")
}

fn agent_url(ctx: &HttpContext, id: &str) -> String {
    ctx.api_url(&format!("agents/{}", path_segment(id)))
}

fn templates_url(ctx: &HttpContext) -> String {
    ctx.api_url("agents/templates")
}

fn template_url(ctx: &HttpContext, id: &str) -> String {
    ctx.api_url(&format!("agents/templates/{}", path_segment(id)))
}

/// Creates an agent (`POST /v1beta/agents`).
pub async fn create_agent(ctx: &HttpContext, agent: &Agent) -> Result<Agent, GenaiError> {
    tracing::debug!("Creating agent: id={:?}", agent.id);
    let text = send_and_read(ctx, reqwest::Method::POST, &agents_url(ctx), Some(agent)).await?;
    deserialize_with_context(&text, "Agent from create")
}

/// Retrieves an agent by ID (`GET /v1beta/agents/{id}`).
pub async fn get_agent(ctx: &HttpContext, agent_id: &str) -> Result<Agent, GenaiError> {
    require_id(agent_id, "agent")?;
    tracing::debug!("Getting agent: ID={agent_id}");
    let text = send_and_read(
        ctx,
        reqwest::Method::GET,
        &agent_url(ctx, agent_id),
        NO_BODY,
    )
    .await?;
    deserialize_with_context(&text, "Agent from get")
}

/// Lists agents (`GET /v1beta/agents`).
pub async fn list_agents(
    ctx: &HttpContext,
    template: Option<&str>,
    page_size: Option<u32>,
    page_token: Option<&str>,
) -> Result<AgentListResponse, GenaiError> {
    tracing::debug!(
        "Listing agents: template={template:?}, page_size={page_size:?}, page_token={page_token:?}"
    );

    let url = with_query(agents_url(ctx), &[("template", template)]);
    let url = with_paging(url, page_size, page_token);
    let text = send_and_read(ctx, reqwest::Method::GET, &url, NO_BODY).await?;
    deserialize_with_context(&text, "AgentListResponse")
}

/// Updates an agent (`PATCH /v1beta/agents/{id}`).
pub async fn update_agent(
    ctx: &HttpContext,
    agent_id: &str,
    update: &AgentUpdate,
    update_mask: Option<&str>,
) -> Result<Agent, GenaiError> {
    require_id(agent_id, "agent")?;
    tracing::debug!("Updating agent: ID={agent_id}, update_mask={update_mask:?}");
    let url = with_query(agent_url(ctx, agent_id), &[("update_mask", update_mask)]);
    let text = send_and_read(ctx, reqwest::Method::PATCH, &url, Some(update)).await?;
    deserialize_with_context(&text, "Agent from update")
}

/// Deletes an agent (`DELETE /v1beta/agents/{id}`).
pub async fn delete_agent(ctx: &HttpContext, agent_id: &str) -> Result<(), GenaiError> {
    require_id(agent_id, "agent")?;
    tracing::debug!("Deleting agent: ID={agent_id}");
    send_and_read(
        ctx,
        reqwest::Method::DELETE,
        &agent_url(ctx, agent_id),
        NO_BODY,
    )
    .await?;
    Ok(())
}

/// Creates a template (`POST /v1beta/agents/templates`).
pub async fn create_template(
    ctx: &HttpContext,
    request: &CreateAgentTemplateRequest,
) -> Result<AgentTemplate, GenaiError> {
    tracing::debug!("Creating agent template: id={:?}", request.id);
    let text = send_and_read(
        ctx,
        reqwest::Method::POST,
        &templates_url(ctx),
        Some(request),
    )
    .await?;
    deserialize_with_context(&text, "AgentTemplate from create")
}

/// Retrieves a template (`GET /v1beta/agents/templates/{id}`): the newest
/// version, or the one named.
pub async fn get_template(
    ctx: &HttpContext,
    template_id: &str,
    version: Option<u32>,
) -> Result<AgentTemplate, GenaiError> {
    require_id(template_id, "agent template")?;
    tracing::debug!("Getting agent template: ID={template_id}, version={version:?}");
    let id = match version {
        Some(version) => AgentTemplateRef::pinned(template_id, version).to_string(),
        None => template_id.to_string(),
    };
    let text = send_and_read(ctx, reqwest::Method::GET, &template_url(ctx, &id), NO_BODY).await?;
    deserialize_with_context(&text, "AgentTemplate from get")
}

/// Lists templates (`GET /v1beta/agents/templates`).
pub async fn list_templates(
    ctx: &HttpContext,
    page_size: Option<u32>,
    page_token: Option<&str>,
) -> Result<AgentTemplateListResponse, GenaiError> {
    tracing::debug!("Listing agent templates: page_size={page_size:?}, page_token={page_token:?}");
    let url = with_paging(templates_url(ctx), page_size, page_token);
    let text = send_and_read(ctx, reqwest::Method::GET, &url, NO_BODY).await?;
    deserialize_with_context(&text, "AgentTemplateListResponse")
}

/// Updates a template (`PATCH /v1beta/agents/templates/{id}`), which makes
/// a new version.
pub async fn update_template(
    ctx: &HttpContext,
    template_id: &str,
    update: &AgentTemplateUpdate,
    update_mask: Option<&str>,
) -> Result<AgentTemplate, GenaiError> {
    require_id(template_id, "agent template")?;
    tracing::debug!("Updating agent template: ID={template_id}, update_mask={update_mask:?}");
    let url = with_query(
        template_url(ctx, template_id),
        &[("update_mask", update_mask)],
    );
    let text = send_and_read(ctx, reqwest::Method::PATCH, &url, Some(update)).await?;
    deserialize_with_context(&text, "AgentTemplate from update")
}

/// Deletes a template, every version of it
/// (`DELETE /v1beta/agents/templates/{id}`).
pub async fn delete_template(ctx: &HttpContext, template_id: &str) -> Result<(), GenaiError> {
    require_id(template_id, "agent template")?;
    tracing::debug!("Deleting agent template: ID={template_id}");
    send_and_read(
        ctx,
        reqwest::Method::DELETE,
        &template_url(ctx, template_id),
        NO_BODY,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_agents_url_construction() {
        let ctx = HttpContext::new(reqwest::Client::new(), "k".to_string(), vec![]);
        assert_eq!(
            agents_url(&ctx),
            "https://generativelanguage.googleapis.com/v1beta/agents"
        );
        assert_eq!(
            agent_url(&ctx, "my-agent"),
            "https://generativelanguage.googleapis.com/v1beta/agents/my-agent"
        );
        assert_eq!(
            template_url(&ctx, "reviewer@v2"),
            "https://generativelanguage.googleapis.com/v1beta/agents/templates/reviewer%40v2"
        );
        // A path-metacharacter ID is encoded, not interpolated raw.
        assert_eq!(
            agent_url(&ctx, "a/b?c"),
            "https://generativelanguage.googleapis.com/v1beta/agents/a%2Fb%3Fc"
        );
    }
}
