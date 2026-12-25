//! Agent resource types for the `/v1beta/agents` API.
//!
//! Custom agents package a base agent, system instruction, tools, and a base
//! environment under a reusable ID. Once created, run them with
//! [`InteractionBuilder::with_agent()`](crate::InteractionBuilder::with_agent).
//!
//! Manage agents through the [`Agents`] handle from [`Client::agents`]:
//! [`create`](Agents::create), [`get`](Agents::get),
//! [`list`](Agents::list), [`update`](Agents::update) and
//! [`delete`](Agents::delete). Agent templates, versioned definitions that
//! agents are made from, are under [`Agents::templates`].
//!
//! See `docs/AGENTS_AND_BACKGROUND.md` for the full agents flow and the list
//! of managed agent IDs.
//!
//! # IDs
//!
//! Methods take the bare ID ([`Agent::id`]), not a `agents/...` resource name:
//! the ID is percent-encoded into a single path segment, so a resource name
//! addresses nothing and 404s. An empty or dot-segment ID fails
//! locally with [`GenaiError::InvalidInput`]
//! before any request.
//!
//! A template's ID on the wire carries its version (`reviewer@v2`).
//! [`AgentTemplateRef`] holds the pair, and the template methods take the
//! bare ID it gives ([`AgentTemplateRef::id`]).
//!
//! # A template's environment
//!
//! An agent made from a template gets its environment once, when it is
//! created ([`Agent::environment_id`]). A later version of the template
//! reaches the agent's other fields, whether it follows the newest version
//! or is moved to it, but not that environment: the agent reports the new
//! definition as its [`base_environment`](Agent::base_environment) and goes
//! on running with the old files. For the new environment, either:
//!
//! - make a new agent; or
//! - delete the environment
//!   ([`Environments::delete`](crate::Environments::delete)), losing what
//!   the agent wrote there, and run the agent with
//!   [`RemoteEnvironment::new()`](crate::RemoteEnvironment::new). That
//!   makes one from the current definition, which the agent then keeps. Its
//!   ID is in `base_environment`, and `environment_id` stays unset. Until
//!   that run, one that sets no environment is a `400`.
//!
//! To change files and keep the rest, write into the environment with
//! [`EnvironmentFiles::upload`](crate::EnvironmentFiles::upload).

mod template_ref;
mod templates;

pub use template_ref::AgentTemplateRef;
pub use templates::{
    AgentTemplate, AgentTemplateListResponse, AgentTemplateUpdate, AgentTemplates,
    CreateAgentTemplateRequest, ListAgentTemplates,
};

use crate::client::Client;
use crate::errors::GenaiError;
use crate::paging;
use serde::{Deserialize, Serialize};

use crate::environments::EnvironmentSpec;
use crate::request::{AgentConfig, AntigravityConfig};
use crate::tools::Tool;

/// An agent definition for the `/v1beta/agents` resource.
///
/// Agent `tools` support a subset of the tool union: `code_execution`,
/// `function`, `google_search`, `mcp_server` and `url_context`, the list
/// the API's validation error gives. Other tool types are rejected.
///
/// # Example
///
/// ```
/// use genai_rs::{Agent, EnvironmentSource, RemoteEnvironment, Tool};
///
/// let agent = Agent::new("customer-sentinel", genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
///     .with_system_instruction("You monitor customer feedback.")
///     .with_description("Watches feedback channels and summarizes sentiment")
///     .add_tool(Tool::code_execution())
///     .with_base_environment(
///         RemoteEnvironment::new()
///             .add_source(EnvironmentSource::gcs("gs://feedback", "/data")),
///     );
/// ```
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[non_exhaustive]
pub struct Agent {
    /// The unique identifier for the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The base agent to extend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_agent: Option<String>,
    /// The base agent's configuration: an
    /// [`AntigravityConfig`] (its `model` and
    /// `max_total_tokens`), set with
    /// [`with_agent_config`](Self::with_agent_config).
    ///
    /// Stored and echoed back on create, get and list, with
    /// `max_total_tokens` as a string int64 (`"50000"`). The agent keeps only
    /// an Antigravity config: a config of another type is stored as
    /// `{"type": "antigravity"}`, its settings dropped, and an unknown field
    /// is `400 Unknown parameter`. The field is the open
    /// [`AgentConfig`] so that what the API echoes reads back whole; setting
    /// it directly sends any JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_config: Option<AgentConfig>,
    /// System instruction for the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<String>,
    /// Agent description for developers to quickly read and understand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tools available to the agent (subset: `code_execution`,
    /// `function`, `google_search`, `mcp_server`, `url_context`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// The environment configuration for the agent — a string environment ID
    /// or a typed remote environment. A templated agent's comes from its
    /// template's [`environment`](AgentTemplate::environment), at the
    /// version it uses now: it is not what the agent runs in once the
    /// template's environment has changed. See
    /// [A template's environment](crate::agents#a-templates-environment).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_environment: Option<EnvironmentSpec>,
    /// Create only: the environment to provision for this agent, set with
    /// [`with_environment`](Self::with_environment). No response carries it;
    /// read [`environment_id`](Self::environment_id) instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentSpec>,
    /// Output only. The agent's own environment, provisioned when it was
    /// created with an [`environment`](Self::environment) or from a
    /// template. A template update does not change or replace it (see
    /// [A template's environment](crate::agents#a-templates-environment)).
    /// The API ignores it on a create, and deletes the environment with the
    /// agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    /// The template the agent was made from, and whether it is pinned to
    /// one version ([`AgentTemplateRef::version`]) or follows the newest
    /// ([`AgentTemplateRef::is_latest`]). Absent on a standalone agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<AgentTemplateRef>,
    /// Fields the API returned that this struct does not model, preserved
    /// for roundtrip (Evergreen).
    ///
    /// Without this, a deserialize-then-serialize cycle silently drops any
    /// field the crate has not modeled yet — invisible to the caller, and
    /// unrecoverable. Create, get and list serve the same shape, and create
    /// echoes the agent.
    ///
    /// **Also read on serialize into a request body.** [`Agents::create`]
    /// sends this whole struct, so `extra` is an *outbound* escape hatch too —
    /// a way to send a field the crate has not modeled yet, exactly like
    /// [`CreateEnvironmentRequest::extra`](crate::CreateEnvironmentRequest::extra).
    /// It also means a get-modify-create cycle echoes unmodeled server
    /// fields back.
    ///
    /// A key that collides with a modeled field **wins on serialize** via
    /// `serde_json::to_value`, matching the request-side escape hatches.
    /// (`to_string` on a flattened struct emits both keys rather than
    /// deduplicating; don't hand-serialize colliding keys.)
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Agent {
    /// Creates an agent definition. `POST /v1beta/agents` requires both
    /// arguments: `id` names the agent (an existing id is a 409), and
    /// `base_agent` is the managed agent it extends.
    ///
    /// The only accepted base agent is
    /// [`DEFAULT_ANTIGRAVITY_AGENT`](crate::DEFAULT_ANTIGRAVITY_AGENT), bare or
    /// as `agents/<id>` (stored bare). Deep Research and model ids are
    /// rejected with `400 Unsupported 'base_agent'.`, and an empty one with
    /// `400 'base_agent' must be specified.`
    #[must_use]
    pub fn new(id: impl Into<String>, base_agent: impl Into<String>) -> Self {
        Self {
            id: Some(id.into()),
            base_agent: Some(base_agent.into()),
            ..Default::default()
        }
    }

    /// Creates an agent definition from a template: pinned to one version,
    /// or following the newest, as `template` says.
    ///
    /// The template supplies everything but the
    /// [`description`](Self::with_description), the one other field a
    /// templated agent may set: the rest is a
    /// `400 Templated agents cannot specify ...`. The API reports the
    /// template's values on the agent it returns.
    ///
    /// The agent gets its environment now and keeps it, even when it follows
    /// the newest version. See
    /// [A template's environment](crate::agents#a-templates-environment).
    ///
    /// ```
    /// use genai_rs::{Agent, AgentTemplateRef};
    ///
    /// // Stays on version 3 whatever happens to the template.
    /// let stable = Agent::from_template("reviewer-prod", AgentTemplateRef::pinned("reviewer", 3));
    /// // Moves to each new version as it is made.
    /// let canary = Agent::from_template("reviewer-next", AgentTemplateRef::latest("reviewer"));
    /// # assert_eq!(serde_json::to_value(&stable).unwrap()["template"], "reviewer@v3");
    /// # assert_eq!(serde_json::to_value(&canary).unwrap()["template"], "reviewer@latest");
    /// ```
    #[must_use]
    pub fn from_template(id: impl Into<String>, template: AgentTemplateRef) -> Self {
        Self {
            id: Some(id.into()),
            template: Some(template),
            ..Default::default()
        }
    }

    /// Sets the base agent's configuration: the model the agent reasons
    /// with, and its token cap.
    ///
    /// It takes an [`AntigravityConfig`], the only config the resource keeps:
    /// another type is stored as a bare `{"type": "antigravity"}` and its
    /// settings lost.
    ///
    /// ```
    /// use genai_rs::{Agent, AntigravityConfig};
    ///
    /// let agent = Agent::new("reviewer", genai_rs::DEFAULT_ANTIGRAVITY_AGENT).with_agent_config(
    ///     AntigravityConfig::new()
    ///         .with_model(genai_rs::DEFAULT_MODEL)
    ///         .with_max_total_tokens(50_000),
    /// );
    /// assert_eq!(
    ///     serde_json::to_value(&agent).unwrap()["agent_config"],
    ///     serde_json::json!({
    ///         "type": "antigravity",
    ///         "model": genai_rs::DEFAULT_MODEL,
    ///         "max_total_tokens": 50_000
    ///     })
    /// );
    /// ```
    #[must_use]
    pub fn with_agent_config(mut self, config: AntigravityConfig) -> Self {
        self.agent_config = Some(config.into());
        self
    }

    /// Sets the system instruction for the agent.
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

    /// Adds a tool to the agent's tool list.
    ///
    /// The API accepts the subset `code_execution`, `function`,
    /// `google_search`, `mcp_server` and `url_context` for agents.
    #[must_use]
    pub fn add_tool(mut self, tool: impl Into<Tool>) -> Self {
        self.tools.get_or_insert_with(Vec::new).push(tool.into());
        self
    }

    /// Sets the base environment (string ID or typed remote environment).
    #[must_use]
    pub fn with_base_environment(mut self, environment: impl Into<EnvironmentSpec>) -> Self {
        self.base_environment = Some(environment.into());
        self
    }

    /// Provisions an environment for this agent when it is created, whose
    /// ID comes back as [`environment_id`](Self::environment_id).
    ///
    /// Given an environment's ID, the agent gets a copy with its files, not
    /// that environment itself. An interaction that sets no environment runs
    /// in the agent's; one that sets
    /// [`RemoteEnvironment::new()`](crate::RemoteEnvironment::new) gets a
    /// fresh one.
    ///
    /// Instead of, never beside, [`with_base_environment`](Self::with_base_environment)
    /// (`400 Only one of 'environment' or 'base_environment' can be
    /// specified.`) or a template. It cannot be updated later.
    #[must_use]
    pub fn with_environment(mut self, environment: impl Into<EnvironmentSpec>) -> Self {
        self.environment = Some(environment.into());
        self
    }
}

/// A partial update for an agent (`PATCH /v1beta/agents/{id}`), sent with
/// [`Agents::update`].
///
/// Only the set fields are sent, and the API changes only those. A
/// templated agent takes [`with_template`](Self::with_template), to move
/// between versions of its template, and
/// [`with_description`](Self::with_description); everything else comes from
/// the template (`400 Templated agents cannot specify ...`). A standalone
/// agent takes the rest, and cannot be given a template.
///
/// [`with_update_mask`](Self::with_update_mask) names the fields to change,
/// and is how a field is cleared: name it and leave it unset.
///
/// # Example
///
/// ```
/// use genai_rs::{AgentTemplateRef, AgentUpdate};
///
/// // Move a pinned agent to version 4 of its template.
/// let update = AgentUpdate::new().with_template(AgentTemplateRef::pinned("reviewer", 4));
/// assert_eq!(
///     serde_json::to_value(&update).unwrap(),
///     serde_json::json!({"template": "reviewer@v4"})
/// );
///
/// // Clear the description. The mask travels in the query string.
/// let clear = AgentUpdate::new().with_update_mask("description");
/// assert_eq!(serde_json::to_value(&clear).unwrap(), serde_json::json!({}));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentUpdate {
    /// The version of its template the agent uses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<AgentTemplateRef>,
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
    /// The new tool list, replacing the agent's whole list. The API reads an
    /// empty one as unset; clear the list through the mask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// New base environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_environment: Option<EnvironmentSpec>,
    /// Comma-separated fields for the API to change (e.g.
    /// `"description,tools"`). [`Agents::update`] sends it as the
    /// `update_mask` query parameter; it is never part of the body. `None`
    /// omits the parameter.
    ///
    /// The API applies it strictly: a field that is set but not named is
    /// ignored without an error, and one that is named but not set is
    /// cleared.
    #[serde(skip)]
    pub update_mask: Option<String>,
    /// Fields the crate does not model yet, sent as they are. A key that
    /// collides with a modeled field wins, as on [`Agent::extra`].
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl AgentUpdate {
    /// Creates an empty update. Sent as it is, it is a
    /// `400 At least one field to update must be provided.`
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves a templated agent to another version of its template, or to
    /// following the newest. The template itself cannot change
    /// (`400 Cannot change template ID of an existing agent.`).
    ///
    /// The agent keeps the environment it was created with, even when the
    /// new version defines another. See
    /// [A template's environment](crate::agents#a-templates-environment).
    #[must_use]
    pub fn with_template(mut self, template: AgentTemplateRef) -> Self {
        self.template = Some(template);
        self
    }

    /// Sets a new base agent.
    #[must_use]
    pub fn with_base_agent(mut self, base_agent: impl Into<String>) -> Self {
        self.base_agent = Some(base_agent.into());
        self
    }

    /// Sets a new base agent configuration, as
    /// [`Agent::with_agent_config`] does.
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

    /// Adds a tool to the update's tool list, which replaces the agent's:
    /// add every tool the agent should have.
    #[must_use]
    pub fn add_tool(mut self, tool: impl Into<Tool>) -> Self {
        self.tools.get_or_insert_with(Vec::new).push(tool.into());
        self
    }

    /// Sets a new base environment.
    #[must_use]
    pub fn with_base_environment(mut self, environment: impl Into<EnvironmentSpec>) -> Self {
        self.base_environment = Some(environment.into());
        self
    }

    /// Sets the `update_mask` query parameter: comma-separated field names
    /// such as `"description,tools"`. See [`update_mask`](Self::update_mask).
    #[must_use]
    pub fn with_update_mask(mut self, mask: impl Into<String>) -> Self {
        self.update_mask = Some(mask.into());
        self
    }
}

/// Response for `GET /v1beta/agents` (list).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[non_exhaustive]
pub struct AgentListResponse {
    /// The agents on this page. A null or malformed list degrades to
    /// empty; malformed elements drop individually.
    #[serde(deserialize_with = "crate::serde_util::deserialize_lenient_vec")]
    pub agents: Vec<Agent>,
    /// Token for the next page. Absent when there are no more pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
    /// Fields the crate does not model yet, kept so a deserialize/serialize
    /// round trip preserves them. A list envelope is where the API is
    /// likeliest to add something (a total count, a page-size echo).
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

paging::impl_list_page!(AgentListResponse, agents: Agent);

impl Client {
    /// The `/v1beta/agents` resource: create, get, list, update and delete
    /// custom agents, and manage their [templates](Agents::templates).
    ///
    /// The handle borrows the client and is `Copy`; see
    /// [IDs](crate::agents#ids) for what the methods take.
    ///
    /// ```no_run
    /// # async fn example(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
    /// let agent = client.agents().get("customer-sentinel").await?;
    /// # let _ = agent;
    /// # Ok(())
    /// # }
    /// ```
    pub fn agents(&self) -> Agents<'_> {
        Agents { client: self }
    }
}

/// The `/v1beta/agents` resource, from [`Client::agents`].
///
/// Methods take `self` by value, so each call's future holds only the client
/// borrow, never the handle: `client.agents().get(id)` can be stored or
/// joined with others. See [IDs](crate::agents#ids).
#[derive(Clone, Copy, Debug)]
#[must_use = "a resource handle does nothing until you call one of its methods"]
pub struct Agents<'a> {
    client: &'a Client,
}

impl<'a> Agents<'a> {
    /// Creates a custom agent.
    ///
    /// Once created, run the agent with
    /// [`InteractionBuilder::with_agent()`](crate::InteractionBuilder::with_agent)
    /// using its ID.
    ///
    /// Live behavior (dated in `docs/INTERACTIONS_API_GAP.md`):
    /// - Works on a standard Gemini API key. `id` and `base_agent` are
    ///   required (`400 Invalid agent id: ` /
    ///   `400 'base_agent' must be specified.`), and
    ///   [`DEFAULT_ANTIGRAVITY_AGENT`](crate::DEFAULT_ANTIGRAVITY_AGENT) is
    ///   the only accepted base agent (`400 Unsupported 'base_agent'.`
    ///   otherwise). The response echoes the agent; an existing `id` is
    ///   `409 Requested entity already exists`.
    /// - `tools` on an agent accepts `code_execution`, `function`,
    ///   `google_search`, `mcp_server` and `url_context` (the API's own
    ///   validation error).
    /// - Managed agent IDs (e.g. `antigravity-preview-09-2026`) are not
    ///   retrievable through `GET /v1beta/agents/{id}` (404).
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP request fails, the API returns an error,
    /// or response parsing fails.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use genai_rs::{Agent, Client, Tool};
    ///
    /// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("api-key".to_string());
    ///
    /// let agent = client
    ///     .agents()
    ///     .create(
    ///         &Agent::new("customer-sentinel", genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
    ///             .with_system_instruction("You monitor customer feedback.")
    ///             .add_tool(Tool::code_execution()),
    ///     )
    ///     .await?;
    ///
    /// // Run it. Agents run in the background, and an Antigravity-based
    /// // agent needs an environment (or a base environment on the agent).
    /// let response = client.interaction()
    ///     .with_agent(agent.id.as_deref().unwrap_or("customer-sentinel"))
    ///     .with_environment(genai_rs::RemoteEnvironment::new())
    ///     .with_background(true)
    ///     .with_text("Summarize this week's feedback")
    ///     .create()
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn create(self, agent: &Agent) -> Result<Agent, GenaiError> {
        crate::http::agents::create_agent(&self.client.http, agent).await
    }

    /// Retrieves an agent by ID.
    ///
    /// # Errors
    ///
    /// Returns an error if the agent doesn't exist, the HTTP request fails,
    /// or response parsing fails.
    pub async fn get(self, agent_id: &str) -> Result<Agent, GenaiError> {
        crate::http::agents::get_agent(&self.client.http, agent_id).await
    }

    /// Lists agents: configure the returned [`ListAgents`], then call
    /// [`send`](ListAgents::send) for one page, or
    /// [`pages`](ListAgents::pages) / [`items`](ListAgents::items) to
    /// stream them all.
    pub fn list(self) -> ListAgents<'a> {
        ListAgents::new(self.client, None)
    }

    /// The `/v1beta/agents/templates` resource: versioned agent definitions.
    pub fn templates(self) -> AgentTemplates<'a> {
        AgentTemplates {
            client: self.client,
        }
    }

    /// Updates an agent with the fields set on `update`, sending its
    /// [`update_mask`](AgentUpdate::update_mask), if any, as the
    /// `update_mask` query parameter, and returns the updated agent.
    ///
    /// # Errors
    ///
    /// Returns an error if the agent doesn't exist, the update is empty or
    /// sets a field the agent cannot change (see [`AgentUpdate`]), the HTTP
    /// request fails, or response parsing fails.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use genai_rs::{AgentTemplateRef, AgentUpdate};
    ///
    /// # async fn example(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
    /// let update = AgentUpdate::new().with_template(AgentTemplateRef::pinned("reviewer", 4));
    /// client.agents().update("reviewer-prod", &update).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn update(self, agent_id: &str, update: &AgentUpdate) -> Result<Agent, GenaiError> {
        crate::http::agents::update_agent(
            &self.client.http,
            agent_id,
            update,
            update.update_mask.as_deref(),
        )
        .await
    }

    /// Deletes an agent by ID, and with it the environment provisioned for
    /// it ([`Agent::environment_id`]).
    ///
    /// Deleting an ID that names no agent succeeds.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP request fails or the API refuses it.
    pub async fn delete(self, agent_id: &str) -> Result<(), GenaiError> {
        crate::http::agents::delete_agent(&self.client.http, agent_id).await
    }
}

paging::list_builder! {
    /// A `GET /v1beta/agents` request, from [`Agents::list`].
    ///
    /// End it with [`send`](Self::send) for one page, or
    /// [`pages`](Self::pages) / [`items`](Self::items) to follow
    /// `next_page_token` to the end of the list. The page size and the
    /// template filter are sent with every page.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    ///
    /// # async fn example(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
    /// // One page
    /// let page = client.agents().list().with_page_size(50).send().await?;
    /// println!("{} agents, more: {}", page.agents.len(), page.next_page_token.is_some());
    ///
    /// // Every agent, across pages
    /// let all: Vec<genai_rs::Agent> = client.agents().list().items().try_collect().await?;
    /// # let _ = all;
    /// # Ok(())
    /// # }
    /// ```
    pub struct ListAgents<'a> {
        template: Option<String>,
    }
    page: AgentListResponse => Agent;
    label: "agents";

    /// Sets the maximum number of agents per page. Sent with every page.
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

    /// Streams every agent across pages, in server order. Same rules as
    /// [`pages`](Self::pages).
    fn items;

    fetch: |http, page_size, token| crate::http::agents::list_agents(
        http,
        template.as_deref(),
        page_size,
        token.as_deref(),
    ),
}

impl ListAgents<'_> {
    /// Only agents made from this template. A bare ID lists all of them;
    /// an [`AgentTemplateRef`] lists those holding that same reference: the
    /// ones pinned to its version, or the ones following the newest.
    pub fn with_template(mut self, template: impl Into<String>) -> Self {
        self.template = Some(template.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environments::{EnvironmentSource, RemoteEnvironment};
    use serde_json::json;

    #[test]
    fn list_agents_setters_fill_the_query() {
        let client = Client::new("k".to_string());
        let list = client.agents().list();
        assert_eq!(list.page_size, None);
        assert_eq!(list.page_token, None);

        let list = list
            .with_page_size(5)
            .with_page_token("t1")
            // `with_*` replaces.
            .with_page_token("t2");
        assert_eq!(list.page_size, Some(5));
        assert_eq!(list.page_token.as_deref(), Some("t2"));
    }

    #[test]
    fn agents_handle_and_list_debug_redact_the_api_key() {
        let client = Client::new("secret-api-key".to_string());
        for debug in [
            format!("{:?}", client.agents()),
            format!("{:?}", client.agents().list().with_page_token("t")),
        ] {
            assert!(!debug.contains("secret-api-key"), "{debug}");
            assert!(debug.contains("[REDACTED]"), "{debug}");
        }
    }

    #[test]
    fn test_agent_serialization_matches_spec_shape() {
        // New format documented in the generated bindings:
        // {"id": ..., "base_agent": ..., "system_instruction": ...,
        //  "base_environment": {"type": "remote", "sources": [...]},
        //  "tools": [{"type": "code_execution"}]}
        // The bindings' example uses `"base_agent": ""`, which the API
        // rejects with `'base_agent' must be specified.` (2026-10-30).
        let agent = Agent::new("customer-sentinel", crate::DEFAULT_ANTIGRAVITY_AGENT)
            .with_system_instruction("You monitor customer feedback.")
            .add_tool(Tool::code_execution())
            .with_base_environment(
                RemoteEnvironment::new()
                    .add_source(EnvironmentSource::gcs("gs://feedback", "/data")),
            );

        let value = serde_json::to_value(&agent).unwrap();
        assert_eq!(value["id"], "customer-sentinel");
        assert_eq!(value["base_agent"], crate::DEFAULT_ANTIGRAVITY_AGENT);
        assert_eq!(
            value["system_instruction"],
            "You monitor customer feedback."
        );
        assert_eq!(value["tools"][0]["type"], "code_execution");
        assert_eq!(value["base_environment"]["type"], "remote");
        assert_eq!(
            value["base_environment"]["sources"][0]["source"],
            "gs://feedback"
        );
        assert!(value.get("description").is_none());
    }

    #[test]
    fn test_agent_new_sets_both_required_fields() {
        let agent = Agent::new("a", "b");
        assert_eq!(agent.id.as_deref(), Some("a"));
        assert_eq!(agent.base_agent.as_deref(), Some("b"));
        assert_eq!(
            serde_json::to_value(&agent).unwrap(),
            json!({"id": "a", "base_agent": "b"})
        );
    }

    /// Create responses observed live (2026-12-25).
    #[test]
    fn a_templated_agent_reads_its_template_and_environment() {
        let wire = json!({
            "id": "a",
            "base_agent": crate::DEFAULT_ANTIGRAVITY_AGENT,
            "template": "reviewer@latest",
            "environment_id": "3e2ef5e0dbf0cffd363dd79b1d7dce3b",
            "base_environment": {"mode": "on_demand", "type": "remote"}
        });
        let agent: Agent = serde_json::from_value(wire.clone()).unwrap();
        let template = agent.template.as_ref().unwrap();
        assert_eq!(template.id(), "reviewer");
        assert!(template.is_latest());
        assert_eq!(
            agent.environment_id.as_deref(),
            Some("3e2ef5e0dbf0cffd363dd79b1d7dce3b")
        );
        assert!(agent.extra.is_empty(), "{:?}", agent.extra);
        assert_eq!(serde_json::to_value(&agent).unwrap(), wire);
    }

    #[test]
    fn an_agent_from_a_template_sends_only_its_id_and_template() {
        assert_eq!(
            serde_json::to_value(Agent::from_template("a", AgentTemplateRef::pinned("t", 2)))
                .unwrap(),
            json!({"id": "a", "template": "t@v2"})
        );
        assert_eq!(
            serde_json::to_value(Agent::new("a", "b").with_environment("env-1")).unwrap(),
            json!({"id": "a", "base_agent": "b", "environment": "env-1"})
        );
    }

    #[test]
    fn agent_updates_send_only_what_was_set_and_never_the_mask() {
        let update = AgentUpdate::new()
            .with_base_agent("base")
            .with_agent_config(AntigravityConfig::new().with_max_total_tokens(5))
            .with_system_instruction("s")
            .with_description("d")
            .add_tool(Tool::code_execution())
            .add_tool(Tool::url_context())
            .with_base_environment("env-1")
            .with_update_mask("tools")
            .with_update_mask("description");
        assert_eq!(update.update_mask.as_deref(), Some("description"));
        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            json!({
                "base_agent": "base",
                "agent_config": {"type": "antigravity", "max_total_tokens": 5},
                "system_instruction": "s",
                "description": "d",
                "tools": [{"type": "code_execution"}, {"type": "url_context"}],
                "base_environment": "env-1"
            })
        );
        assert_eq!(
            serde_json::to_value(AgentUpdate::new().with_template(AgentTemplateRef::latest("t")))
                .unwrap(),
            json!({"template": "t@latest"})
        );
    }

    #[test]
    fn test_agent_base_environment_string_id() {
        let agent = Agent::new("my-agent", crate::DEFAULT_ANTIGRAVITY_AGENT)
            .with_base_environment("env42bare0");
        let value = serde_json::to_value(&agent).unwrap();
        assert_eq!(value["base_environment"], "env42bare0");
    }

    #[test]
    fn test_agent_roundtrip() {
        let json = json!({
            "id": "helper",
            "base_agent": "gemini-base",
            "system_instruction": "Help users.",
            "description": "A helper agent",
            "tools": [
                {"type": "google_search"},
                {"type": "mcp_server", "name": "fs", "url": "https://mcp.example.com/fs"}
            ],
            "base_environment": "env1bare0"
        });

        let agent: Agent = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(agent.id.as_deref(), Some("helper"));
        assert_eq!(agent.tools.as_ref().unwrap().len(), 2);
        assert!(matches!(
            agent.base_environment,
            Some(EnvironmentSpec::Id(ref id)) if id == "env1bare0"
        ));

        let back = serde_json::to_value(&agent).unwrap();
        assert_eq!(back, json);
    }

    #[test]
    fn test_agent_unknown_tool_preserved() {
        // Evergreen: unknown tool types on an agent are preserved
        let json = json!({
            "id": "future",
            "tools": [{"type": "quantum_solver", "qubits": 128}]
        });
        let agent: Agent = serde_json::from_value(json.clone()).unwrap();
        let tools = agent.tools.as_ref().unwrap();
        assert!(tools[0].is_unknown());
        assert_eq!(tools[0].unknown_tool_type(), Some("quantum_solver"));
        assert_eq!(serde_json::to_value(&agent).unwrap(), json);
    }

    #[test]
    fn test_agent_list_response_deserialization() {
        let json = json!({
            "agents": [{"id": "a1"}, {"id": "a2"}],
            "next_page_token": "tok"
        });
        let list: AgentListResponse = serde_json::from_value(json).unwrap();
        assert_eq!(list.agents.len(), 2);
        assert_eq!(list.next_page_token.as_deref(), Some("tok"));

        let empty: AgentListResponse = serde_json::from_str("{}").unwrap();
        assert!(empty.agents.is_empty());
        assert!(empty.next_page_token.is_none());

        // Present-but-degenerate list keys degrade like the trigger and
        // environment envelopes, rather than erroring the page.
        let null: AgentListResponse = serde_json::from_value(json!({"agents": null})).unwrap();
        assert!(null.agents.is_empty());
        let bad: AgentListResponse =
            serde_json::from_value(json!({"agents": "corrupted"})).unwrap();
        assert!(bad.agents.is_empty());

        // The element-drop arm, pinned on the concrete type like its
        // webhooks counterpart: a wrong-typed modeled field or a
        // non-object element drops alone; the good siblings survive.
        let partial: AgentListResponse = serde_json::from_value(
            json!({"agents": [{"id": "a1"}, {"id": 42}, "not-an-object", {"id": "a2"}]}),
        )
        .unwrap();
        assert_eq!(partial.agents.len(), 2);
        assert_eq!(partial.agents[0].id.as_deref(), Some("a1"));
        assert_eq!(partial.agents[1].id.as_deref(), Some("a2"));
    }

    // --- Evergreen `extra` passthrough on response shapes (#406) ---

    #[test]
    fn agent_preserves_unknown_response_fields() {
        // The API echoes agents verbatim today, but an unmodeled field is
        // entirely plausible here.
        let wire = serde_json::json!({
            "id": "agent_1",
            "description": "test",
            "future_capability": ["a", "b"]
        });

        let agent: Agent = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            agent.extra.get("future_capability"),
            Some(&serde_json::json!(["a", "b"]))
        );
        assert_eq!(serde_json::to_value(&agent).unwrap(), wire);
    }

    #[test]
    fn agent_without_unknown_fields_has_empty_extra() {
        let agent: Agent = serde_json::from_value(serde_json::json!({"id": "agent_1"})).unwrap();
        assert!(agent.extra.is_empty());
        assert_eq!(
            serde_json::to_value(&agent).unwrap(),
            serde_json::json!({"id": "agent_1"})
        );
    }

    #[test]
    fn agent_extra_survives_a_list_response() {
        // The flatten must work through the list envelope too, not just on a
        // directly-deserialized agent.
        let wire = serde_json::json!({"agents": [{"id": "a1", "future": 1}]});
        let list: AgentListResponse = serde_json::from_value(wire).unwrap();
        assert_eq!(
            list.agents[0].extra.get("future"),
            Some(&serde_json::json!(1))
        );
    }

    /// The create echo observed live 2026-11-05: `agent_config` is modeled,
    /// and the token cap comes back as a string, kept as sent.
    #[test]
    fn agent_config_is_sent_and_read_back() {
        let agent = Agent::new("a1", crate::DEFAULT_ANTIGRAVITY_AGENT).with_agent_config(
            crate::AntigravityConfig::new()
                .with_model("m")
                .with_max_total_tokens(50_000),
        );
        assert_eq!(
            serde_json::to_value(&agent).unwrap()["agent_config"],
            json!({"type": "antigravity", "model": "m", "max_total_tokens": 50_000})
        );

        let wire = json!({
            "id": "genai-rs-wp2b-agentcfg",
            "base_agent": crate::DEFAULT_ANTIGRAVITY_AGENT,
            "agent_config": {"model": "m", "max_total_tokens": "50000", "type": "antigravity"}
        });
        let echoed: Agent = serde_json::from_value(wire.clone()).unwrap();
        let config = echoed.agent_config.as_ref().expect("agent_config");
        assert_eq!(config.config_type(), Some("antigravity"));
        assert!(echoed.extra.is_empty(), "{:?}", echoed.extra);
        assert_eq!(serde_json::to_value(&echoed).unwrap(), wire);
    }
}
