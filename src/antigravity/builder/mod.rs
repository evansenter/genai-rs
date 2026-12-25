//! [`AgentBuilder`]: configuration setters and `spawn()`. Hook setters live
//! in `hooks.rs`, harness option setters in `options.rs`, spawn-time checks
//! in `validate.rs`, and the translation to the harness's `HarnessConfig` in
//! `wire.rs`.

use super::agent::Opening;
use super::hooks::LifecycleHooks;
use super::policies::PolicyEngine;
use super::process::{self, HarnessProcess};
use super::protocol;
use super::session::{Session, WireContext};
use super::tools::ToolDispatcher;
use super::triggers::CustomTrigger;
use super::turn_requests::ClientCode;
use super::{
    AgentBehavior, AntigravityAgent, AntigravityError, Capabilities, McpServer, Policy,
    PostToolHook, PreToolHook, QuestionHook, Subagent, SystemInstructions, TriggerConfig,
    handshake, triggers,
};
use crate::wire::WireInspector;
use crate::{CallableFunction, ToolService};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

mod hooks;
mod options;
mod policy_targets;
mod validate;
mod wire;
mod workspaces;

use options::HarnessOptions;

// =============================================================================
// Builder
// =============================================================================

/// Default wall-clock budget for a single agent turn.
///
/// Generous enough for real agent work (tool calls, subagents) while still
/// bounding the failure mode that motivated having a default at all: a
/// harness that stops signalling turn completion hangs rather than errors.
/// Override with [`AgentBuilder::with_turn_timeout`], or remove it
/// deliberately with [`AgentBuilder::without_turn_timeout`].
pub const DEFAULT_TURN_TIMEOUT: Duration = Duration::from_secs(300);

/// Whether the caller has chosen a per-turn budget, and what.
///
/// Three states rather than `Option<Duration>` because "unset" and
/// "explicitly unlimited" must resolve differently: the first gets
/// [`DEFAULT_TURN_TIMEOUT`], the second gets nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TurnBudget {
    /// No choice made — resolves to [`DEFAULT_TURN_TIMEOUT`].
    #[default]
    Unset,
    /// `without_turn_timeout()`: run until the harness ends the turn.
    Unlimited,
    /// `with_turn_timeout(d)`.
    Explicit(Duration),
}

impl TurnBudget {
    fn resolve(self) -> Option<Duration> {
        match self {
            Self::Unset => Some(DEFAULT_TURN_TIMEOUT),
            Self::Unlimited => None,
            Self::Explicit(d) => Some(d),
        }
    }
}

/// Builder for [`AntigravityAgent`]. Create via
/// [`AntigravityAgent::builder`].
#[derive(Default)]
pub struct AgentBuilder {
    harness_path: Option<PathBuf>,
    api_key: Option<String>,
    gemini_base_url: Option<String>,
    model: Option<String>,
    system_instructions: Option<SystemInstructions>,
    workspaces: Vec<String>,
    tools: Vec<Arc<dyn CallableFunction>>,
    tool_services: Vec<Arc<dyn ToolService>>,
    mcp_servers: Vec<McpServer>,
    policies: Vec<Policy>,
    pre_tool: Option<PreToolHook>,
    pub(super) questions: Option<QuestionHook>,
    post_tool: Option<PostToolHook>,
    lifecycle: LifecycleHooks,
    save_dir: Option<String>,
    conversation_id: Option<String>,
    capabilities: Capabilities,
    response_schema: Option<Value>,
    app_data_dir: Option<String>,
    skills_paths: Vec<String>,
    turn_timeout: TurnBudget,
    inspectors: Vec<Arc<dyn WireInspector>>,
    triggers: Vec<TriggerConfig>,
    custom_triggers: Vec<CustomTrigger>,
    subagents: Vec<Subagent>,
    /// Whether to announce workspace roots in the effective system
    /// instructions. `None` means the default (on); see
    /// [`Self::with_workspace_announcement`].
    workspace_announcement: Option<bool>,
    /// `None` leaves the harness default (autonomous).
    agent_behavior: Option<AgentBehavior>,
    /// Whether to confine file tools to the workspaces. `None` means the
    /// default (on); see [`Self::with_workspace_containment`].
    workspace_containment: Option<bool>,
    /// Model, subagent and harness options (`options.rs`).
    options: HarnessOptions,
}

// Prints the API key redacted (D-067); destructured without `..`, so a new
// field fails to compile here until it is printed, redacted or left out.
impl std::fmt::Debug for AgentBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            harness_path,
            api_key,
            gemini_base_url,
            model,
            system_instructions: _,
            workspaces,
            tools,
            tool_services: _,
            mcp_servers,
            policies,
            pre_tool: _,
            questions: _,
            post_tool: _,
            lifecycle,
            save_dir: _,
            conversation_id: _,
            capabilities,
            response_schema: _,
            app_data_dir: _,
            skills_paths: _,
            turn_timeout: _,
            inspectors: _,
            triggers,
            custom_triggers,
            subagents,
            workspace_announcement: _,
            agent_behavior: _,
            workspace_containment: _,
            options,
        } = self;
        f.debug_struct("AgentBuilder")
            .field("harness_path", harness_path)
            .field("api_key", &crate::redact::optional(api_key.as_ref()))
            .field("gemini_base_url", gemini_base_url)
            .field("model", model)
            .field("workspaces", workspaces)
            .field("tools", &tools.len())
            .field("mcp_servers", &mcp_servers.len())
            .field("policies", &policies.len())
            .field("capabilities", capabilities)
            .field("triggers", &(triggers.len() + custom_triggers.len()))
            .field("subagents", &subagents.len())
            .field("lifecycle", lifecycle)
            .field("options", options)
            .finish_non_exhaustive()
    }
}

impl AgentBuilder {
    /// Sets an explicit path to the `localharness` binary, in place of
    /// discovery: `ANTIGRAVITY_HARNESS_PATH`, site-packages and `PATH` are
    /// not searched. When the path is not a file, `spawn()` fails with
    /// [`AntigravityError::HarnessNotFound`] naming it.
    #[must_use]
    pub fn with_harness_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.harness_path = Some(path.into());
        self
    }

    /// Sets the Gemini API key used by the harness for model calls.
    ///
    /// The harness is then started without `GEMINI_API_KEY` and
    /// `GOOGLE_API_KEY` in its environment, so the commands it runs
    /// (`run_command`) and its MCP servers do not see your key. Set the
    /// variable with [`Self::add_harness_env`] to give them one.
    ///
    /// A blank key (empty or whitespace) counts as no key: the harness
    /// would treat it as unset and fall back to its environment's
    /// `GEMINI_API_KEY`, so `spawn()` treats it the same way.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Points the harness's model calls at another Gemini API host: a
    /// gateway or recording proxy, or a scripted local server in tests (see
    /// `docs/TESTING.md`). The harness appends the usual
    /// `/v1beta/models/<model>:streamGenerateContent?alt=sse` path and sends
    /// the key in the `x-goog-api-key` header.
    ///
    /// Needs a non-blank [`Self::with_api_key`]; `spawn()` fails with
    /// [`AntigravityError::Config`] without one. Without a configured key
    /// (an empty one included) the harness falls back to its own
    /// environment's `GEMINI_API_KEY` and sends *that* to the custom host
    /// (harness 0.1.23), which would hand a real key
    /// to whatever the URL names. Pass the key that host expects, or any
    /// placeholder for a server that checks none.
    #[must_use]
    pub fn with_gemini_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.gemini_base_url = Some(base_url.into());
        self
    }

    /// Sets the text model (default: [`DEFAULT_MODEL`](crate::DEFAULT_MODEL)).
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Sets the agent's system instructions.
    ///
    /// A string is **added to** the harness's own prompt, under a
    /// `<user_system_instructions>` section, as in the Python SDK: the
    /// harness keeps its tool guidance, safety rules, workspace list,
    /// skills list and built-in subagents.
    /// [`SystemInstructions::custom`] replaces that prompt instead, and
    /// [`SystemInstructions::harness_default`] lets you replace its
    /// identity line and add sections of your own.
    ///
    /// ```rust,no_run
    /// use genai_rs::antigravity::{AntigravityAgent, SystemInstructions};
    ///
    /// let added = AntigravityAgent::builder()
    ///     .with_system_instructions("Review for security issues only.");
    /// let replaced = AntigravityAgent::builder()
    ///     .with_system_instructions(SystemInstructions::custom("You are a linter."));
    /// # let _ = (added, replaced);
    /// ```
    #[must_use]
    pub fn with_system_instructions(mut self, instructions: impl Into<SystemInstructions>) -> Self {
        self.system_instructions = Some(instructions.into());
        self
    }

    /// Adds a custom tool: the `<Name>Callable` the `#[tool]` macro
    /// generates, or a [`CallableFunction`] of your own.
    ///
    /// ```rust,no_run
    /// use genai_rs::antigravity::AntigravityAgent;
    /// use genai_rs_macros::tool;
    ///
    /// /// Looks up an order's status.
    /// #[tool(order_id(description = "The order's id"))]
    /// fn order_status(order_id: String) -> String {
    ///     format!("{order_id}: shipped")
    /// }
    ///
    /// let builder = AntigravityAgent::builder().add_tool(OrderStatusCallable);
    /// # let _ = builder;
    /// ```
    #[must_use]
    pub fn add_tool(mut self, tool: impl CallableFunction + 'static) -> Self {
        self.tools.push(Arc::new(tool));
        self
    }

    /// Adds a [`ToolService`], whose tools share state. Pass a clone of an
    /// `Arc` to share the service itself, with another agent or with the
    /// Interactions API.
    #[must_use]
    pub fn add_tool_service(mut self, service: impl ToolService + 'static) -> Self {
        self.tool_services.push(Arc::new(service));
        self
    }

    /// Adds an MCP server for the harness to connect to.
    #[must_use]
    pub fn add_mcp_server(mut self, server: McpServer) -> Self {
        self.mcp_servers.push(server);
        self
    }

    /// Adds a tool policy. See [`policy`] for constructors.
    ///
    /// A rule naming the tool beats a server-wide MCP rule, which beats the
    /// wildcard; within a tier deny beats ask beats allow, whatever the
    /// order (the harness evaluator's precedence; see the [`policy`] module
    /// docs). So `[deny_all(), allow("get_weather")]` allows only
    /// `get_weather`. When no rule matches, the call is allowed (default
    /// open), subject to the pre-tool hook.
    ///
    /// Policies judge a subagent's calls too (since harness 0.1.24).
    ///
    /// `spawn()` fails with [`AntigravityError::Config`] on a rule for a
    /// tool the agent could not have, which is usually a misspelled name
    /// (see [`Policy::unlisted`]).
    ///
    /// [`policy`]: super::policy
    #[must_use]
    pub fn add_policy(mut self, policy: Policy) -> Self {
        self.policies.push(policy);
        self
    }

    /// Sets the directory where the harness persists trajectories,
    /// enabling session resume via [`Self::with_conversation_id`].
    #[must_use]
    pub fn with_save_dir(mut self, dir: impl Into<String>) -> Self {
        self.save_dir = Some(dir.into());
        self
    }

    /// Resumes a saved conversation by id (see
    /// [`AntigravityAgent::conversation_id`]). Requires
    /// [`Self::with_save_dir`] pointing at the same directory.
    #[must_use]
    pub fn with_conversation_id(mut self, id: impl Into<String>) -> Self {
        self.conversation_id = Some(id.into());
        self
    }

    /// Configures which built-in harness tools are available.
    /// Default: the read-only set.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Sets how the harness frames the agent's task (default: the
    /// harness's, which is [`AgentBehavior::Autonomous`]).
    ///
    /// [`BuiltinTool::AskQuestion`](super::BuiltinTool::AskQuestion) needs
    /// [`AgentBehavior::Interactive`]: the default autonomous prompt tells
    /// the model the user will not answer, so it asks in prose rather than
    /// calling the tool, and an [`on_questions`](Self::on_questions) hook
    /// never fires. `spawn()` warns about that combination.
    #[must_use]
    pub fn with_agent_behavior(mut self, behavior: AgentBehavior) -> Self {
        self.agent_behavior = Some(behavior);
        self
    }

    /// Sets a JSON schema for structured final output (delivered through
    /// [`ChatResponse::structured_output`]).
    ///
    /// [`ChatResponse::structured_output`]: super::ChatResponse::structured_output
    #[must_use]
    pub fn with_response_schema(mut self, schema: Value) -> Self {
        self.response_schema = Some(schema);
        self
    }

    /// Sets the harness's application data directory.
    #[must_use]
    pub fn with_app_data_dir(mut self, dir: impl Into<String>) -> Self {
        self.app_data_dir = Some(dir.into());
        self
    }

    /// Adds a directory to search for agent skills (`SKILL.md` files). The
    /// harness lists them in its own prompt, so custom
    /// [`SystemInstructions`] hide them from the model; they cannot be
    /// combined with [`Self::add_inline_skill`] (`spawn()` refuses, as the
    /// harness does not support both).
    #[must_use]
    pub fn add_skills_path(mut self, path: impl Into<String>) -> Self {
        self.skills_paths.push(path.into());
        self
    }

    /// Sets a wall-clock budget per turn. A turn that exceeds it is stopped,
    /// as by [`cancel`](super::AgentTurn::cancel), and fails with
    /// [`AntigravityError::Timeout`].
    ///
    /// The budget starts when `chat` or `start_turn` is called, so it counts
    /// the wait behind earlier turns, and every message to the harness in the
    /// turn: a harness that has stopped reading fails the turn on time rather
    /// than holding it. A turn the agent starts itself has the same budget,
    /// from when it begins. A `Duration` too large to add to the clock
    /// (`Duration::MAX`) sets no deadline, as
    /// [`without_turn_timeout`](Self::without_turn_timeout) does.
    ///
    /// Defaults to [`DEFAULT_TURN_TIMEOUT`]. Raise it for agents that
    /// legitimately run long (deep subagent trees, many tool calls); lower
    /// it for interactive use where a stall should surface fast.
    ///
    /// The budget includes custom tools and hooks. Each call runs on a
    /// thread of its own, so one that blocks holds up nothing else. At the
    /// deadline an async tool is dropped at its next `.await`; a hook, or a
    /// synchronous tool body that blocks, cannot be stopped, and runs on with
    /// its result discarded. Dropping the runtime (the end of
    /// `#[tokio::main]`) waits for such a tool body, so one that may block for
    /// long should bound itself. It does not wait for a hook, whose thread is
    /// detached: the process can exit with the hook part-way.
    #[must_use]
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = TurnBudget::Explicit(timeout);
        self
    }

    /// Removes the per-turn budget entirely, so a turn runs until the
    /// harness ends it.
    ///
    /// Deliberately explicit rather than the default. An unbounded turn
    /// does not fail when the harness stops signalling completion — it
    /// *hangs*, which is strictly less diagnosable than an error and looks
    /// identical to latency. That is not hypothetical: harness 0.1.10
    /// renamed the terminal trajectory state, and every turn ran to its
    /// budget with no error, no failed parse, and nothing in the logs.
    /// Callers who want that behavior should say so.
    #[must_use]
    pub fn without_turn_timeout(mut self) -> Self {
        self.turn_timeout = TurnBudget::Unlimited;
        self
    }

    /// Registers a wire inspector receiving this session's
    /// [`WireEvent`](crate::wire::WireEvent)s (harness spawn, WebSocket
    /// traffic, harness stderr). The `LOUD_WIRE` environment variable
    /// additionally installs the standard stderr printer, exactly like the
    /// Interactions client.
    ///
    /// The inspector must not block: it runs on the task that reads the
    /// harness, and one that holds it up for about five seconds loses the
    /// session, since the harness closes a connection nobody reads. Hand
    /// slow work to a channel.
    #[must_use]
    pub fn add_wire_inspector(mut self, inspector: Arc<dyn WireInspector>) -> Self {
        self.inspectors.push(inspector);
        self
    }

    /// Adds a recurring client-side trigger: after `spawn()`, a timer task
    /// sends [`InputEvent::AutomatedTrigger`](protocol::InputEvent) with the
    /// trigger's message every interval, **deferred while a turn is in
    /// flight** (missed intervals collapse into one delivery). Each starts a
    /// turn of its own (see
    /// [`background_turns`](AntigravityAgent::background_turns)). See
    /// [`triggers`] for the full delivery semantics and
    /// lifecycle guarantees.
    ///
    /// The interval must be non-zero and the message not empty; `spawn()`
    /// fails with [`AntigravityError::Config`] otherwise.
    #[must_use]
    pub fn add_trigger(mut self, trigger: TriggerConfig) -> Self {
        self.triggers.push(trigger);
        self
    }

    /// Adds a custom trigger (the Python SDK's `@trigger`): an async
    /// function, started after `spawn()`, that sends the agent messages
    /// through its [`TriggerContext`](triggers::TriggerContext) whenever it
    /// decides to. [`triggers::on_file_change`] builds one that watches a
    /// path. Deliveries wait while a turn runs; see [`triggers`].
    ///
    /// ```rust,no_run
    /// # use genai_rs::antigravity::AntigravityAgent;
    /// # let (_jobs, mut queue) = tokio::sync::mpsc::channel::<u32>(8);
    /// let builder = AntigravityAgent::builder()
    ///     .add_custom_trigger(|ctx| async move {
    ///         while let Some(job) = queue.recv().await {
    ///             ctx.send(format!("Process job {job}.")).await?;
    ///         }
    ///         Ok(())
    ///     })
    ///     // ...
    ///     ;
    /// # let _ = builder;
    /// ```
    ///
    /// An error the trigger returns is logged and ends that trigger only.
    #[must_use]
    pub fn add_custom_trigger<F, Fut>(mut self, trigger: F) -> Self
    where
        F: FnOnce(triggers::TriggerContext) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), AntigravityError>> + Send + 'static,
    {
        self.custom_triggers
            .push(Box::new(move |context| Box::pin(trigger(context))));
        self
    }

    /// Adds a static subagent the parent agent can delegate to via the
    /// `invoke_subagent` builtin, which must be enabled with
    /// [`Self::with_capabilities`] (it is write-capable, so the safety gate
    /// requires a policy or pre-tool hook). Nesting, the allow-list and `define_subagent` are set
    /// with [`Self::with_max_subagent_depth`],
    /// [`Self::with_allowed_subagents`] and
    /// [`Self::with_define_subagent_tool`]. This agent's policies, pre-tool
    /// hook, workspace containment and `run_command` sandbox hold for a
    /// subagent's calls too (since harness 0.1.24; earlier ones skipped all
    /// but the sandbox).
    ///
    /// Custom tools listed on the subagent (by name) must also be
    /// registered on this builder (`add_tool` / `add_tool_service`);
    /// `spawn()` fails with [`AntigravityError::Config`] on a dangling
    /// reference, a duplicate subagent name, or without the builtin.
    #[must_use]
    pub fn add_subagent(mut self, subagent: Subagent) -> Self {
        self.subagents.push(subagent);
        self
    }

    /// Launches the harness, performs the handshake, connects the
    /// WebSocket, initializes the conversation, and runs the session-start
    /// hook ([`Self::on_session_start`]) when one is set.
    ///
    /// # Errors
    ///
    /// - [`AntigravityError::Config`] when the configuration cannot work or
    ///   would be unsafe, before anything starts: write-capable built-ins
    ///   (other than `schedule`, see
    ///   [`BuiltinTool::Schedule`](super::BuiltinTool::Schedule)) or MCP
    ///   servers enabled without any policy or pre-tool hook (safety
    ///   parity with the reference SDK), a model or a Gemini base URL
    ///   configured without a non-blank API key, and the other checks the
    ///   setters name.
    /// - [`AntigravityError::HarnessNotFound`] when discovery fails, or
    ///   when the path [`Self::with_harness_path`] or
    ///   `ANTIGRAVITY_HARNESS_PATH` names is not a file.
    /// - [`AntigravityError::Io`] when discovery is cut short by the
    ///   runtime shutting down.
    /// - [`AntigravityError::HandshakeFailed`], with the harness's stderr
    ///   tail, when the binary cannot be started or the stdio handshake
    ///   fails (no reply within 10 s, or one that does not decode).
    /// - [`AntigravityError::InitFailed`], with the harness's stderr tail,
    ///   for any failure after the handshake: the WebSocket connect (5
    ///   attempts), the initialization exchange, or the session-start hook
    ///   (30 s each), a harness that closes the connection or sends what
    ///   this client cannot read included. The error that caused it, when
    ///   one did, is its [`source()`](std::error::Error::source): an
    ///   [`AntigravityError::WebSocket`] or [`AntigravityError::Protocol`]
    ///   error, the session-start hook's failed answer, or the
    ///   [`AntigravityError::Turn`] error of a harness message that fails a
    ///   turn (a cancelled trajectory, say) before the hook is called.
    pub async fn spawn(mut self) -> Result<AntigravityAgent, AntigravityError> {
        let opening = self.open().await?;
        Ok(self.run(opening))
    }

    /// Runs the agent on the conversation opened. Its triggers start only
    /// now that the conversation is live.
    pub(super) fn run(self, opening: Opening) -> AntigravityAgent {
        AntigravityAgent::run(
            opening,
            self.turn_timeout.resolve(),
            self.triggers,
            self.custom_triggers,
        )
    }

    /// Starts the harness and opens the conversation.
    ///
    /// Boxed so that it is compiled here: an `async fn` is compiled again in
    /// each crate that awaits it, and this one reaches most of the client.
    pub(super) fn open(&mut self) -> BoxFuture<'_, Result<Opening, AntigravityError>> {
        Box::pin(self.open_session())
    }

    async fn open_session(&mut self) -> Result<Opening, AntigravityError> {
        let dispatcher = ToolDispatcher::new(&self.tools, &self.tool_services);
        self.validate(&dispatcher)?;
        self.warn_hooks_not_consulted();
        let policy_engine = PolicyEngine::new(self.policies.clone());

        let binary = process::discover_harness(self.harness_path.as_deref()).await?;

        let mut inspectors = self.inspectors.clone();
        if let Some(printer) = crate::wire::env_inspector() {
            inspectors.push(Arc::new(printer));
        }
        let wire = WireContext::new(inspectors);

        // Stdio handshake.
        let input_config = handshake::InputConfig {
            storage_directory: self.save_dir.clone().unwrap_or_default(),
            port: 0,
            bind_address: String::new(),
            client_info: Some(handshake::ClientInfo {
                language: "rust".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                language_version: env!("CARGO_PKG_RUST_VERSION").to_string(),
            }),
            env: self.options.harness_env.clone(),
        };
        let (mut harness, output_config) =
            HarnessProcess::spawn(&binary, &input_config, self.withholds_env_key(), &wire).await?;
        if let Err(e) = self.refuse_subagents_an_old_harness_lets_loose(harness.version()) {
            harness.kill().await;
            return Err(e);
        }

        // WebSocket connect (retry with backoff).
        let session = match Session::connect(output_config.port, &output_config.api_key, wire).await
        {
            Ok(session) => session,
            Err(e) => {
                let stderr = harness.stderr_tail().await;
                harness.kill().await;
                return Err(AntigravityError::init_failed_by(
                    "connecting to the harness failed",
                    stderr,
                    e,
                ));
            }
        };

        // Conversation init.
        let config = self.build_harness_config(&dispatcher);
        let sandbox_requested = self.sandboxes_commands();
        let init = protocol::InitializeConversationEvent {
            config: Some(config),
        };

        let client = ClientCode {
            dispatcher,
            policy_engine: Arc::new(policy_engine),
            pre_tool: self.pre_tool.take(),
            questions: self.questions.take(),
            post_tool: self.post_tool.take(),
            lifecycle: std::mem::take(&mut self.lifecycle),
            reported_calls: Default::default(),
        };
        let mut opening = Opening::new(harness, session, client);

        let started = match opening.initialize(init).await {
            Ok(()) => opening.start_session().await,
            Err(e) => Err(e),
        };
        match started {
            Ok(()) => {
                if sandbox_requested
                    && let Some(status) = &opening.sandbox_status
                    && status.available == Some(false)
                {
                    tracing::warn!(
                        "run_command asked for the OS sandbox, which is unavailable ({}); \
                         commands will fail rather than run unsandboxed",
                        status
                            .unavailable_reason
                            .as_deref()
                            .unwrap_or("no reason given")
                    );
                }
                Ok(opening)
            }
            Err(e) => {
                opening.session.close().await;
                opening.harness.kill().await;
                Err(e.with_version_note(opening.harness.version()))
            }
        }
    }

    /// Warns when a hook is set beside something the harness does not ask it
    /// about: the `schedule` builtin for a pre-tool hook, and for a pre-turn
    /// hook what starts turns without a message, a trigger or the agent's
    /// own timers. Not a refusal, as a caller may want the hook for the rest.
    fn warn_hooks_not_consulted(&self) {
        if self.pre_tool.is_some() && self.schedule_owner().is_some() {
            tracing::warn!(
                "on_pre_tool is set beside BuiltinTool::Schedule, and the harness does not \
                 consult the pre-tool hook on schedule or manage_task: the agent can set any \
                 timer it likes. Leave the builtin disabled to prevent that."
            );
        }
        if self.lifecycle.pre_turn.is_none() {
            return;
        }
        if !(self.triggers.is_empty() && self.custom_triggers.is_empty()) {
            tracing::warn!(
                "on_pre_turn is set beside a trigger, and the harness does not consult the \
                 pre-turn hook on a turn a trigger starts: a trigger's turn runs without it. \
                 Decide in the trigger whether to send."
            );
        }
        if self.capabilities.is_enabled(super::BuiltinTool::Schedule) {
            tracing::warn!(
                "on_pre_turn is set beside BuiltinTool::Schedule, and the harness does not \
                 consult the pre-turn hook on a turn the agent's own timer starts, nor any \
                 policy or hook on the timers it sets. Leave the builtin disabled if every turn \
                 must pass the hook."
            );
        }
    }

    /// The configured API key, unless it is blank. The harness treats an
    /// empty key as unset and falls back to its environment's
    /// `GEMINI_API_KEY`, so a blank key must count as none here too.
    fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref().filter(|key| !key.trim().is_empty())
    }

    /// Whether the harness starts without the environment's API key: when it
    /// is given one of its own. (A base URL needs one, so the environment's
    /// key can never go to a custom host.)
    fn withholds_env_key(&self) -> bool {
        self.api_key().is_some()
    }

    /// Whether a subagent may invoke subagents of its own.
    fn nests_subagents(&self) -> bool {
        self.options
            .max_subagent_depth
            .is_some_and(|depth| depth >= 2)
    }

    /// Whether the agent's own commands run in the OS sandbox: asked for,
    /// and `run_command` enabled (its options apply only then).
    fn sandboxes_commands(&self) -> bool {
        self.capabilities.run_command().sandbox()
            && self.capabilities.is_enabled(super::BuiltinTool::RunCommand)
    }
}

#[cfg(test)]
#[path = "builder_tests.rs"]
mod tests;
