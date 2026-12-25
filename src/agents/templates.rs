//! Agent templates (`/v1beta/agents/templates`): versioned definitions
//! that agents are made from.

use super::AgentTemplateRef;
use crate::client::Client;
use crate::environments::{EnvironmentSpec, RemoteEnvironment};
use crate::errors::GenaiError;
use crate::paging;
use crate::request::{AgentConfig, AntigravityConfig};
use crate::tools::Tool;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// One version of an agent template, as the API returns it.
///
/// Make one with [`CreateAgentTemplateRequest`], and an agent from it with
/// [`Agent::from_template`](super::Agent::from_template), given
/// [`pinned`](Self::pinned) or [`latest`](Self::latest).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[non_exhaustive]
pub struct AgentTemplate {
    /// The template and the version this is, such as `reviewer@v2`.
    /// [`template_id`](Self::template_id) and [`version`](Self::version)
    /// read the parts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<AgentTemplateRef>,
    /// The managed agent the template extends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_agent: Option<String>,
    /// The base agent's configuration, as on
    /// [`Agent::agent_config`](super::Agent::agent_config).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_config: Option<AgentConfig>,
    /// System instruction for the template's agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<String>,
    /// The template's own description. Its agents do not inherit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tools available to the template's agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// The environment each of the template's agents gets its own of when it
    /// is created. It reads back on the agent as
    /// [`base_environment`](super::Agent::base_environment), at the version
    /// the agent uses, though an agent made from an earlier version still
    /// runs in that one's. See
    /// [A template's environment](crate::agents#a-templates-environment).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,
    /// Output only. When this version was made.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::serde_util::deserialize_lenient_timestamp::<_, crate::serde_util::ForAgentTemplate>"
    )]
    pub create_time: Option<Timestamp>,
    /// Fields the API returned that this struct does not model, preserved
    /// for roundtrip (Evergreen).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl AgentTemplate {
    /// The template's bare ID, without the version: what
    /// [`AgentTemplates`]' methods take.
    #[must_use]
    pub fn template_id(&self) -> Option<&str> {
        self.id.as_ref().map(AgentTemplateRef::id)
    }

    /// Which version this is, counting from 1.
    #[must_use]
    pub fn version(&self) -> Option<u32> {
        self.id.as_ref().and_then(AgentTemplateRef::version)
    }

    /// A reference to this very version, for an agent that should stay on
    /// it. `None` when the API gave no version.
    #[must_use]
    pub fn pinned(&self) -> Option<AgentTemplateRef> {
        let id = self.id.as_ref()?;
        Some(AgentTemplateRef::pinned(id.id(), id.version()?))
    }

    /// A reference to the newest version, for an agent that should follow
    /// the template.
    #[must_use]
    pub fn latest(&self) -> Option<AgentTemplateRef> {
        self.template_id().map(AgentTemplateRef::latest)
    }
}

/// The body of a template create, sent with [`AgentTemplates::create`].
///
/// # Example
///
/// ```
/// use genai_rs::{CreateAgentTemplateRequest, Tool};
///
/// let request = CreateAgentTemplateRequest::new(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
///     .with_id("reviewer")
///     .with_system_instruction("You review pull requests.")
///     .add_tool(Tool::code_execution());
/// ```
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CreateAgentTemplateRequest {
    /// The template's bare ID. The API assigns a UUID when it is unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The managed agent to extend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_agent: Option<String>,
    /// An existing agent to copy the definition of, instead of giving one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_agent: Option<String>,
    /// The base agent's configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_config: Option<AgentConfig>,
    /// System instruction for the template's agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<String>,
    /// Developer-facing description of the template.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tools available to the template's agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// The environment each of the template's agents gets its own of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,
    /// Fields the crate does not model yet, sent as they are. A key that
    /// collides with a modeled field wins, as on
    /// [`Agent::extra`](super::Agent::extra).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl CreateAgentTemplateRequest {
    /// A template that extends `base_agent`. The API accepts the base agents
    /// [`Agent::new`](super::Agent::new) does.
    #[must_use]
    pub fn new(base_agent: impl Into<String>) -> Self {
        Self {
            base_agent: Some(base_agent.into()),
            ..Default::default()
        }
    }

    /// A template with the definition of an existing agent.
    ///
    /// The agent's description is not copied, and the fields that are
    /// cannot be given as well (`400 'from_agent' cannot be combined with
    /// ...`).
    #[must_use]
    pub fn from_agent(agent_id: impl Into<String>) -> Self {
        Self {
            from_agent: Some(agent_id.into()),
            ..Default::default()
        }
    }

    /// Sets the template's ID: a bare one, without a version (a `400`
    /// otherwise). One already in use is a 409.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the base agent's configuration, as
    /// [`Agent::with_agent_config`](super::Agent::with_agent_config) does.
    #[must_use]
    pub fn with_agent_config(mut self, config: AntigravityConfig) -> Self {
        self.agent_config = Some(config.into());
        self
    }

    /// Sets the system instruction for the template's agents.
    #[must_use]
    pub fn with_system_instruction(mut self, instruction: impl Into<String>) -> Self {
        self.system_instruction = Some(instruction.into());
        self
    }

    /// Sets the developer-facing description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds a tool, of the types [`Agent::add_tool`](super::Agent::add_tool)
    /// takes.
    #[must_use]
    pub fn add_tool(mut self, tool: impl Into<Tool>) -> Self {
        self.tools.get_or_insert_with(Vec::new).push(tool.into());
        self
    }

    /// Sets the environment each agent gets its own of. A template takes a
    /// definition, not an environment's ID.
    #[must_use]
    pub fn with_environment(mut self, environment: RemoteEnvironment) -> Self {
        self.environment = Some(environment.into());
        self
    }
}

/// A partial update for a template (`PATCH /v1beta/agents/templates/{id}`),
/// sent with [`AgentTemplates::update`].
///
/// Only the set fields are sent; the new version keeps the others.
/// [`with_update_mask`](Self::with_update_mask) names the fields to change,
/// and is how a field is cleared: name it and leave it unset.
///
/// ```
/// use genai_rs::AgentTemplateUpdate;
///
/// // A new instruction, and no description any more.
/// let update = AgentTemplateUpdate::new()
///     .with_system_instruction("You review pull requests, briefly.")
///     .with_update_mask("system_instruction,description");
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentTemplateUpdate {
    /// New base agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_agent: Option<String>,
    /// New base agent configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_config: Option<AgentConfig>,
    /// New system instruction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<String>,
    /// New description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The new tool list, replacing the template's whole list. The API reads
    /// an empty one as unset; clear the list through the mask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// New environment, for agents created from now on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,
    /// Comma-separated fields for the API to change, sent as the
    /// `update_mask` query parameter and never in the body. It works as
    /// [`AgentUpdate::update_mask`](super::AgentUpdate::update_mask) does: a
    /// field that is set but not named is ignored, and one that is named but
    /// not set is cleared.
    #[serde(skip)]
    pub update_mask: Option<String>,
    /// Fields the crate does not model yet, sent as they are. A key that
    /// collides with a modeled field wins, as on
    /// [`Agent::extra`](super::Agent::extra).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl AgentTemplateUpdate {
    /// Creates an empty update. Sent as it is, it is a
    /// `400 At least one field to update must be provided.`
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a new base agent.
    #[must_use]
    pub fn with_base_agent(mut self, base_agent: impl Into<String>) -> Self {
        self.base_agent = Some(base_agent.into());
        self
    }

    /// Sets a new base agent configuration.
    #[must_use]
    pub fn with_agent_config(mut self, config: AntigravityConfig) -> Self {
        self.agent_config = Some(config.into());
        self
    }

    /// Sets a new system instruction.
    #[must_use]
    pub fn with_system_instruction(mut self, instruction: impl Into<String>) -> Self {
        self.system_instruction = Some(instruction.into());
        self
    }

    /// Sets a new description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds a tool to the update's tool list, which replaces the template's:
    /// add every tool the new version should have.
    #[must_use]
    pub fn add_tool(mut self, tool: impl Into<Tool>) -> Self {
        self.tools.get_or_insert_with(Vec::new).push(tool.into());
        self
    }

    /// Sets a new environment, for agents created from now on. The
    /// template's existing agents keep the environment they were created
    /// with, those that follow the newest version included. See
    /// [A template's environment](crate::agents#a-templates-environment).
    #[must_use]
    pub fn with_environment(mut self, environment: RemoteEnvironment) -> Self {
        self.environment = Some(environment.into());
        self
    }

    /// Sets the `update_mask` query parameter: comma-separated field names
    /// such as `"system_instruction,tools"`. See
    /// [`update_mask`](Self::update_mask).
    #[must_use]
    pub fn with_update_mask(mut self, mask: impl Into<String>) -> Self {
        self.update_mask = Some(mask.into());
        self
    }
}

/// Response for `GET /v1beta/agents/templates` (list).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[non_exhaustive]
pub struct AgentTemplateListResponse {
    /// The templates on this page, each at its newest version. A null or
    /// malformed list degrades to empty; malformed elements drop
    /// individually.
    #[serde(deserialize_with = "crate::serde_util::deserialize_lenient_vec")]
    pub agent_templates: Vec<AgentTemplate>,
    /// Token for the next page. Absent when there are no more pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
    /// Fields the crate does not model yet, kept so a deserialize/serialize
    /// round trip preserves them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

paging::impl_list_page!(AgentTemplateListResponse, agent_templates: AgentTemplate);

/// The `/v1beta/agents/templates` resource, from
/// [`Agents::templates`](super::Agents::templates).
///
/// A template is a versioned agent definition: [`create`](Self::create)
/// makes version 1 and every [`update`](Self::update) the next, while the
/// older ones stay readable. An agent made from it is pinned to a version
/// or follows the newest ([`AgentTemplateRef`]). A template cannot be run
/// itself; make an agent from it.
///
/// Methods take the bare ID ([`AgentTemplate::template_id`]). See
/// [IDs](crate::agents#ids).
///
/// ```no_run
/// use genai_rs::{Agent, AgentTemplateUpdate, CreateAgentTemplateRequest};
///
/// # async fn example(client: genai_rs::Client) -> Result<(), Box<dyn std::error::Error>> {
/// let templates = client.agents().templates();
/// let v1 = templates
///     .create(
///         &CreateAgentTemplateRequest::new(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
///             .with_id("reviewer")
///             .with_system_instruction("You review pull requests."),
///     )
///     .await?;
///
/// // This agent stays on version 1.
/// let pinned = v1.pinned().ok_or("no version")?;
/// client.agents().create(&Agent::from_template("reviewer-prod", pinned)).await?;
///
/// let update = AgentTemplateUpdate::new().with_system_instruction("Review briefly.");
/// let v2 = templates.update("reviewer", &update).await?;
/// assert_eq!(v2.version(), Some(2));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug)]
#[must_use = "a resource handle does nothing until you call one of its methods"]
pub struct AgentTemplates<'a> {
    pub(super) client: &'a Client,
}

impl<'a> AgentTemplates<'a> {
    /// Creates a template and returns its version 1.
    ///
    /// # Errors
    ///
    /// Returns an error if the ID is in use (409), the agent named by
    /// [`from_agent`](CreateAgentTemplateRequest::from_agent()) doesn't
    /// exist, the HTTP request fails, or response parsing fails.
    pub async fn create(
        self,
        request: &CreateAgentTemplateRequest,
    ) -> Result<AgentTemplate, GenaiError> {
        crate::http::agents::create_template(&self.client.http, request).await
    }

    /// Retrieves a template's newest version, given its bare ID.
    ///
    /// An ID with a version suffix, as [`AgentTemplate::id`] holds, gets
    /// that version instead: pass [`AgentTemplate::template_id`] for the
    /// newest.
    ///
    /// # Errors
    ///
    /// Returns an error if the template doesn't exist, the HTTP request
    /// fails, or response parsing fails.
    pub async fn get(self, template_id: &str) -> Result<AgentTemplate, GenaiError> {
        crate::http::agents::get_template(&self.client.http, template_id, None).await
    }

    /// Retrieves one version of a template. A version suffix on
    /// `template_id` is replaced by `version`.
    ///
    /// # Errors
    ///
    /// Returns an error if the template or the version doesn't exist, the
    /// HTTP request fails, or response parsing fails.
    pub async fn get_version(
        self,
        template_id: &str,
        version: u32,
    ) -> Result<AgentTemplate, GenaiError> {
        crate::http::agents::get_template(&self.client.http, template_id, Some(version)).await
    }

    /// Lists templates, each at its newest version: configure the returned
    /// [`ListAgentTemplates`], then call [`send`](ListAgentTemplates::send)
    /// for one page, or [`pages`](ListAgentTemplates::pages) /
    /// [`items`](ListAgentTemplates::items) to stream them all.
    pub fn list(self) -> ListAgentTemplates<'a> {
        ListAgentTemplates::new(self.client)
    }

    /// Makes a new version of a template with the fields set on `update`,
    /// sending its [`update_mask`](AgentTemplateUpdate::update_mask), if
    /// any, as the `update_mask` query parameter, and returns that version.
    ///
    /// Agents that follow the newest version change with it; pinned ones do
    /// not. The environment is the exception: no existing agent gets the new
    /// one. See
    /// [A template's environment](crate::agents#a-templates-environment).
    ///
    /// # Errors
    ///
    /// Returns an error if the template doesn't exist, `template_id` has a
    /// version suffix, the update is empty, the HTTP request fails, or
    /// response parsing fails.
    pub async fn update(
        self,
        template_id: &str,
        update: &AgentTemplateUpdate,
    ) -> Result<AgentTemplate, GenaiError> {
        crate::http::agents::update_template(
            &self.client.http,
            template_id,
            update,
            update.update_mask.as_deref(),
        )
        .await
    }

    /// Deletes a template and all its versions.
    ///
    /// Delete its agents first: while one refers to any version, this is a
    /// `400 Cannot delete agent template ...`. List them with
    /// [`ListAgents::with_template`](super::ListAgents::with_template).
    ///
    /// # Errors
    ///
    /// Returns an error if the template doesn't exist or still has agents,
    /// `template_id` has a version suffix, or the HTTP request fails.
    pub async fn delete(self, template_id: &str) -> Result<(), GenaiError> {
        crate::http::agents::delete_template(&self.client.http, template_id).await
    }
}

paging::list_builder! {
    /// A `GET /v1beta/agents/templates` request, from
    /// [`AgentTemplates::list`].
    ///
    /// End it with [`send`](Self::send) for one page, or
    /// [`pages`](Self::pages) / [`items`](Self::items) to follow
    /// `next_page_token` to the end of the list. The page size is sent with
    /// every page.
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    ///
    /// # async fn example(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
    /// let mut templates = client.agents().templates().list().items();
    /// while let Some(template) = templates.try_next().await? {
    ///     println!("{:?}, version {:?}", template.template_id(), template.version());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub struct ListAgentTemplates<'a> {
    }
    page: AgentTemplateListResponse => AgentTemplate;
    label: "agent templates";

    /// Sets the maximum number of templates per page. Sent with every page.
    fn with_page_size;

    /// Starts from this page token, from a previous page's
    /// `next_page_token`.
    fn with_page_token;

    /// Sends the request and returns one page.
    ///
    /// An empty collection comes back as an empty page with no
    /// `next_page_token`.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP request fails or response parsing fails.
    fn send;

    /// Streams every template across pages, in server order. Same rules as
    /// [`pages`](Self::pages).
    fn items;

    fetch: |http, page_size, token| crate::http::agents::list_templates(
        http,
        page_size,
        token.as_deref(),
    ),
}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
