# Agents and Background Execution

An interaction targets either a **model** (`with_model(...)`), which answers
synchronously, or an **agent** (`with_agent(...)`), which runs a multi-step
task and must run in the background. This page covers agents, the resources
around them (custom agents, environments, credentials, triggers), and how to
get results from background work: webhooks, polling, streaming, and
cancellation.

## Managed agents

Google-managed agents known to this crate:

| Agent ID | Constant | Notes |
|----------|----------|-------|
| `deep-research-preview-04-2026` | `genai_rs::DEFAULT_DEEP_RESEARCH_AGENT` | Deep Research |
| `deep-research-max-preview-04-2026` | — | Deep Research Max |
| `deep-research-pro-preview-12-2025` | — | The Deep Research launch preview |
| `antigravity-preview-09-2026` | `genai_rs::DEFAULT_ANTIGRAVITY_AGENT` | Multi-step tasks with file operations and tool use. Requires an [environment](#environments) |

Prefer the constants. Unknown agent ids pass through unchanged, so newer
agents work without a crate update. Availability varies by account.

Agent interactions **require `with_background(true)`**. They also need
storage, which is on by default; `with_store_disabled()` combined with
background is rejected at build time.

## Deep Research

```rust,no_run
use genai_rs::{DeepResearchConfig, ThinkingSummaries, Visualization};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_agent(genai_rs::DEFAULT_DEEP_RESEARCH_AGENT)
    .with_text("What are the current best practices for production REST APIs in Rust?")
    .with_agent_config(
        DeepResearchConfig::new()
            .with_thinking_summaries(ThinkingSummaries::Auto)
            .with_visualization(Visualization::Auto)
            .with_collaborative_planning(true),
    )
    .with_background(true)
    .create()
    .await?;

let interaction_id = response.id.expect("stored interaction has an id");
# let _ = interaction_id;
# Ok(())
# }
```

| Option | Wire field (`agent_config`) | Values | Effect |
|--------|-----------------------------|--------|--------|
| `with_thinking_summaries` | `thinking_summaries` | `"auto"` / `"none"` (the `THINKING_SUMMARIES_*` spelling is rejected) | Reasoning summaries in the output |
| `with_visualization` | `visualization` | `"off"` / `"auto"` | Visualizations in the report |
| `with_collaborative_planning` | `collaborative_planning` | bool | The agent returns a plan and proceeds only after you confirm in the next turn |
| `with_bigquery_tool` | `enable_bigquery_tool` | bool | **Vertex-only**: the Gemini API rejects the field |

Runs take minutes, and the duration varies widely with the question. Get the
result through [webhooks](#webhooks) or [polling](#polling), not a long
request timeout. `examples/deep_research.rs` runs the [polling](#polling)
loop below, and cancels the run when its budget runs out.

## Custom agents (`/v1beta/agents`)

A custom agent bundles an id, a system instruction, tools (a subset:
`code_execution`, `function`, `google_search`, `mcp_server`, `url_context`)
and a base environment. `Agent::new(id, base_agent)` takes both required
fields; the only accepted base agent is `DEFAULT_ANTIGRAVITY_AGENT`. A
standard API key can create custom agents. The dated record is under
[Agents and environments](INTERACTIONS_API_GAP.md#agents-and-environments)
in the gap tracker.

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::{Agent, EnvironmentSource, RemoteEnvironment, Tool};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let agent = client.agents().create(
    &Agent::new("customer-sentinel", genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
        .with_system_instruction("You monitor customer feedback.")
        .with_description("Watches feedback channels and summarizes sentiment")
        .add_tool(Tool::code_execution())
        .with_base_environment(
            RemoteEnvironment::new().add_source(EnvironmentSource::gcs("gs://feedback", "/data")),
        ),
).await?;

// Run it like any agent: .with_agent("customer-sentinel").with_background(true)

let fetched = client.agents().get("customer-sentinel").await?;
let page = client.agents().list().with_page_size(50).send().await?; // one page
let all: Vec<Agent> = client.agents().list().items().try_collect().await?; // every page
client.agents().delete("customer-sentinel").await?;
# Ok(())
# }
```

`list()` returns a builder: `.with_page_size()` and `.with_page_token()`
configure it, and `.send()`, `.pages()` or `.items()` run it
(see [Resource handles and list builders](BUILDER_API.md#resource-handles-and-list-builders)).
A listing lists every agent the key owns. The bindings and the spec give
it a `parent` parameter, which the API ignores (see the
[gap tracker](INTERACTIONS_API_GAP.md#spec-only-query-parameters-live-2026-11-09)),
so the builder has no setter for it.

`Agent::with_agent_config` stores the base agent's configuration, an
`AntigravityConfig` (its model and token cap), with the agent. The API echoes
it back on `Agent::agent_config`, `max_total_tokens` as a string, and keeps
only an Antigravity config: a config of another type is stored as a bare
`{"type": "antigravity"}`.

```rust
use genai_rs::{Agent, AntigravityConfig};

let agent = Agent::new("reviewer", genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
    .with_agent_config(AntigravityConfig::new().with_max_total_tokens(50_000));
# let _ = agent;
```

`client.agents().update(id, &AgentUpdate::new().with_description("..."))`
changes only the fields set. `with_update_mask("description,tools")` names
the fields to change instead: one that is set but not named is ignored, and
one that is named but not set is cleared.

### Agent templates (`/v1beta/agents/templates`)

A template is a versioned agent definition. Creating one makes version 1,
and every update makes the next; older versions stay readable. An agent made
from it says which version it uses with an `AgentTemplateRef`: `pinned`
stays on one version, `latest` follows each update.

```rust,no_run
use genai_rs::{
    Agent, AgentTemplateRef, AgentTemplateUpdate, AgentUpdate, CreateAgentTemplateRequest,
};

# async fn run(client: genai_rs::Client) -> Result<(), Box<dyn std::error::Error>> {
let templates = client.agents().templates();
let v1 = templates.create(
    &CreateAgentTemplateRequest::new(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
        .with_id("reviewer")
        .with_system_instruction("Review the code for bugs."),
).await?;
assert_eq!((v1.template_id(), v1.version()), (Some("reviewer"), Some(1)));

// `v1.pinned()` and `v1.latest()` give the same two references.
let stable = AgentTemplateRef::pinned("reviewer", 1);
let newest = AgentTemplateRef::latest("reviewer");
client.agents().create(&Agent::from_template("reviewer-stable", stable)).await?;
client.agents().create(&Agent::from_template("reviewer-canary", newest)).await?;

// Version 2. The canary changes with it (all but its environment, see
// below); the stable agent does not.
let update = AgentTemplateUpdate::new().with_system_instruction("Review for bugs and style.");
let v2 = templates.update("reviewer", &update).await?;

// Move the stable agent once version 2 has proved itself.
let update = AgentUpdate::new().with_template(v2.pinned().ok_or("no version")?);
client.agents().update("reviewer-stable", &update).await?;
# Ok(())
# }
```

- The API writes a template's ID with its version (`reviewer@v2`), and
  refuses one written so on an update or a delete. `AgentTemplate::template_id`
  is the bare ID and `version` the number. `get` reads the newest version,
  `get_version` a given one, and a listing holds only the newest of each.
- A templated agent sets no field of its own but its description. It can
  move between versions of its template, not to another template, and a
  standalone agent cannot be given one.
- Each templated agent gets an environment of its own, made from the
  template's when it is created (`Agent::environment_id`) and deleted with
  the agent.
- **A template update does not reach the environment of an existing agent**,
  one on `latest` included, and neither does moving a pinned agent.
  `Agent::base_environment` shows the new definition while the agent still
  runs with the old files. To get the new one, create a new agent. Or delete
  the agent's environment, with what the agent wrote there, and run the agent
  once with `RemoteEnvironment::new()`: it gets one made from the current
  definition and keeps it. A single file can be replaced in place with
  `client.environments().files().upload()`.
- A template cannot be run, and cannot be deleted while an agent refers to
  it. `client.agents().list().with_template("reviewer")` lists those agents;
  given an `AgentTemplateRef`, it lists the ones holding that reference.
- `CreateAgentTemplateRequest::from_agent(id)` copies an existing agent's
  definition, all but its description.

`examples/agent_templates.rs` runs this rollout.

## Environments

An agent interaction can run in a sandboxed **environment**: mounted sources
(GCS, inline files, repositories, skill registries), environment variables,
and an outbound network policy. `with_environment(...)` takes either a typed
`RemoteEnvironment` or an environment id string.

```rust,no_run
use genai_rs::{AllowlistEntry, AntigravityConfig, EnvVar, EnvironmentSource, NetworkConfig, RemoteEnvironment};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_agent(genai_rs::DEFAULT_ANTIGRAVITY_AGENT)
    .with_text("Run the test suite and report failures")
    .with_environment(
        RemoteEnvironment::new()
            .add_source(EnvironmentSource::repository("github.com/org/repo", "/workspace"))
            .add_source(EnvironmentSource::inline("/workspace/.env", "MODE=ci"))
            .add_env_var("CI", EnvVar::value("true"))
            .with_network(NetworkConfig::allowlist(vec![AllowlistEntry::new("*.crates.io")])),
    )
    .with_agent_config(AntigravityConfig::new().with_max_total_tokens(200_000))
    .with_background(true)
    .create()
    .await?;

// The server assigns an environment id; pass it to reuse the environment
let env_id = response.environment_id.clone().expect("assigned environment");
# let _ = env_id;
# Ok(())
# }
```

- **Network policy**: omit `with_network` to allow all outbound traffic, use
  `NetworkConfig::Disabled` to turn networking off, or pass an allowlist
  (wildcards supported; `with_transform` injects headers on matching
  requests).
- **`AntigravityConfig`**: `max_total_tokens` and `model` are accepted on
  `DEFAULT_ANTIGRAVITY_AGENT`. The agent defaults to `gemini-3.8-flash`;
  Google's guide lists the 3.8, 3.7, 3.6 and 3.5 Flash models and
  `gemini-3.5-flash-lite` for `with_model()`, and a model the agent doesn't
  offer fails the interaction with 404 `not_found`. Which of those were
  probed is under AntigravityConfig in
  [Enum Wire Formats](ENUM_WIRE_FORMATS.md#antigravityconfig).
- **`max_total_tokens` is a stop threshold, not a hard cap.** It is checked
  between steps, so a run can use several times a small budget. A run it stops
  ends `Incomplete` with no `errors` and no answer
  ([measured runs](INTERACTIONS_API_GAP.md#agents-and-environments)).
- **A refused request can leave an environment behind.** A 400 on an agent
  interaction with an inline environment does not name the environment it may
  have created; find it with `environments().list()`.
- **An existing environment**: `RemoteEnvironment::new().with_environment_id(id)`
  runs the interaction in that environment, with its files (an ID from
  `environments().create()` or a previous interaction's `environment_id`).
  The interaction reports the ID back, and an ID that does not exist is a
  404.
- A custom agent can carry a default environment via
  `Agent::with_base_environment`. An `environment_id` there is accepted and
  silently dropped, so a custom agent can't be pinned to an existing
  environment that way; pass the ID on each interaction instead, or create
  the agent with `Agent::with_environment(id)`, which gives it a copy of that
  environment for its own (`Agent::environment_id`). An interaction with the
  agent that sets no environment runs there.
- **`CodeMenderConfig`** (`agent_config.type: "code-mender"`, with
  `CodeMenderFindRequest`, `CodeMenderFixRequest` and `CodeMenderFile`)
  models the bindings' CodeMender agent config. It is Vertex-only: the
  Gemini API answers `400 The value 'code-mender' is not supported for
  'agent_config.type' on the Gemini API, it is allowed on the Gemini
  Enterprise Agent Platform`.

### Managing environments

Environments are also first-class resources. Create one up front, reference
its id from many interactions, and delete it when done. The full lifecycle
works on a standard API key.

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::{
    CreateEnvironmentRequest, Environment, EnvironmentFile, EnvironmentFileUpload,
    EnvironmentSource,
};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let env = client
    .environments()
    .create(
        &CreateEnvironmentRequest::new()
            .add_source(EnvironmentSource::inline("/workspace/.env", "MODE=ci")),
    )
    .await?;
let env_id = env.id.clone().expect("create returns an id");

// Put a file in before a run, list what the agent left afterwards, and
// read a file back (a directory downloads as a tar archive)
let upload = EnvironmentFileUpload::new(b"a,b\n1,2\n".to_vec(), "text/csv").with_overwrite(true);
client.environments().files().upload(&env_id, "data/input.csv", upload).await?;
let files: Vec<EnvironmentFile> = client
    .environments()
    .files()
    .list(&env_id, "") // "" is the root
    .with_recursive(true)
    .items()
    .try_collect()
    .await?;
let input = client.environments().files().download(&env_id, "data/input.csv").await?;
assert_eq!(input.data, b"a,b\n1,2\n");

// Fork it, files included
let fork = client
    .environments()
    .create(&CreateEnvironmentRequest::from_environment(&env_id))
    .await?;

let fetched = client.environments().get(&env_id).await?;
println!("status={:?} files={:?}", fetched.status, fetched.file_count);
let page = client.environments().list().with_page_size(10).send().await?;
let all: Vec<Environment> = client.environments().list().items().try_collect().await?;
client.environments().delete(&env_id).await?;
# let _ = (files, fork, page, all);
# Ok(())
# }
```

Environment file paths are relative to the root (`""` lists the root), and
`.`/`..` segments are rejected. **Delete what you create.** The spec has an
`expired` status, but don't count on it: environments have stayed `active`
for months after their last use (see the
[gap tracker](INTERACTIONS_API_GAP.md#agents-and-environments)).

### Credentials (`/v1beta/credentials`)

A credential is a server-held secret that an environment references by id,
instead of carrying it inline. Reference it with `EnvVar::credential(id)`
(an environment variable) or `AllowlistEntry::with_credential(id)` (a header
on matching egress). Secret material is write-only: reads return metadata.

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::{
    AllowlistEntry, CreateCredentialRequest, Credential, CredentialType, CredentialUpdate,
    NetworkConfig, RemoteEnvironment,
};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let cred = client
    .credentials()
    .create(&CreateCredentialRequest::bearer_token("s3cret").with_id("github-token"))
    .await?;

// Requests from the sandbox to api.github.com carry the token.
let env = RemoteEnvironment::new().with_network(NetworkConfig::allowlist(vec![
    AllowlistEntry::new("api.github.com").with_credential("github-token"),
]));

// Rotate the secret; the mask travels as the `update_mask` query parameter.
let rotated = CredentialUpdate {
    token: Some("n3w-s3cret".into()),
    ..CredentialUpdate::new(CredentialType::BearerToken)
};
client
    .credentials()
    .update("github-token", &rotated.with_update_mask("token"))
    .await?;

let all: Vec<Credential> = client.credentials().list().items().try_collect().await?;
client.credentials().delete("github-token").await?;
# let _ = (cred, env, all);
# Ok(())
# }
```

Both references take effect at runtime: a bearer credential on an
allowlist entry is injected into requests to that domain, and an
`environment_variable` credential behind `EnvVar::credential` shows the
sandbox only a placeholder, which the egress proxy replaces with the secret
in requests to its `trusted_domains`. An `environment_variable` credential
needs at least one `trusted_domains` entry and an `injection_location`.
`tests/credentials_tests.rs` pins both references; the dated record is
under [Credentials](INTERACTIONS_API_GAP.md#credentials) in the gap
tracker.

## Scheduled triggers (`/v1beta/triggers`)

A trigger runs a stored interaction on a cron schedule, server-side. The
nested interaction must target a **custom agent**: a model-only interaction
is rejected. Create one with `client.agents()` (see
[Custom agents](#custom-agents-v1betaagents)) first.

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::{
    InteractionInput, InteractionRequest, CreateTriggerRequest, TriggerExecution, TriggerStatus,
    TriggerUpdate,
};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let interaction = InteractionRequest {
    agent: Some("my-custom-agent".to_string()),
    input: Some(InteractionInput::Text("Summarize yesterday's alerts".to_string())),
    ..Default::default()
};

// Cron schedule, IANA time zone, the interaction to run
let params = CreateTriggerRequest::new("0 9 * * 1-5", "America/Los_Angeles", interaction)
    .with_display_name("weekday-briefing")
    .with_environment_id("env-id"); // optional
let trigger = client.triggers().create(&params).await?;

let id = trigger.id.clone().expect("created trigger has an id");
let execution = client.triggers().run(&id).await?; // fire now, wait for the run
let recent = client.triggers().list_executions(&id).with_page_size(10).send().await?;
let all: Vec<TriggerExecution> = client.triggers().list_executions(&id).items().try_collect().await?;
client.triggers().update(&id, &TriggerUpdate::new().with_status(TriggerStatus::Paused)).await?;
client.triggers().delete(&id).await?;
# let _ = (execution, recent, all);
# Ok(())
# }
```

The nested request must target a custom agent (an `agents` resource ID, not
a base agent like `DEFAULT_ANTIGRAVITY_AGENT` itself) and must not set
`store`; the API rejects both a model-only request and `store`.
`TriggerUpdate` omits unset fields from the PATCH body, and the server applies
exactly those fields; only `display_name` and `status` are updatable. `run`
returns once the run has ended: the API holds the request until then, up to
the trigger's `execution_timeout_seconds` (at most 600), and answers with the
`TriggerExecution`, whose `status` says how the run ended and, for a
completed run, whose `interaction_id` names what it stored. A client timeout
shorter than the run ends the call, not the run, and a retry fires the
trigger again; `list_executions` lists every firing, one still in progress
included, so check it before retrying
([Reliability](RELIABILITY.md#a-triggers-run)). `list_executions` on a trigger
ID that does not exist returns an empty list, not a 404. The dated record of
these rules is under [Triggers](INTERACTIONS_API_GAP.md#triggers) in the
gap tracker.

## Background execution

`with_background(true)` returns as soon as the interaction is created. It is
required for agents and optional for models.

```rust,no_run
use genai_rs::InteractionStatus;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL) // or .with_agent(...)
    .with_text("Complex analysis task...")
    .with_background(true)
    .create()
    .await?;

match response.status {
    InteractionStatus::InProgress => println!("running: {:?}", response.id),
    InteractionStatus::Completed => println!("done: {}", response.as_text().unwrap_or_default()),
    _ => {}
}
# Ok(())
# }
```

### Webhooks

Webhooks push lifecycle events to your HTTPS endpoint so you don't have to
poll. `WebhookEvent` covers `interaction.requires_action`,
`interaction.completed` and `interaction.failed`, plus the `batch.*` events
and `video.generated`.

Register once for all matching events:

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::{Webhook, WebhookEvent, WebhookState, WebhookUpdate};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let webhook = client.webhooks().create(
    &Webhook::new(
        "https://example.com/hooks/genai",
        vec![WebhookEvent::InteractionCompleted, WebhookEvent::InteractionFailed],
    )
    .with_name("prod-hook"),
).await?;

// Returned only at creation: store it now
let signing_secret = webhook.new_signing_secret.clone().expect("returned on create");
let id = webhook.id.clone().expect("created webhook has an id");

client.webhooks().ping(&id).await?;                                   // test delivery
let rotated = client.webhooks().rotate_signing_secret(&id, None).await?;
client.webhooks().update(&id, &WebhookUpdate::new().with_state(WebhookState::Disabled)).await?;
let all: Vec<Webhook> = client.webhooks().list().items().try_collect().await?; // every page
client.webhooks().delete(&id).await?;
# let _ = (signing_secret, rotated, all);
# Ok(())
# }
```

`update()` applies the fields set on the `WebhookUpdate`;
`.with_update_mask("state")` adds the optional `update_mask` query parameter,
which the API ignores (see Webhooks in
[Enum Wire Formats](ENUM_WIRE_FORMATS.md#webhooks)).

Or route one request, which overrides the registered webhooks for it and
echoes `user_metadata` on every event:

```rust,no_run
use genai_rs::WebhookConfig;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_agent(genai_rs::DEFAULT_DEEP_RESEARCH_AGENT)
    .with_text("Research the history of quantum computing")
    .with_background(true)
    .with_webhook_config(
        WebhookConfig::new()
            .with_uris(vec!["https://example.com/hooks/genai".to_string()])
            .with_user_metadata(serde_json::json!({"job_id": "job-42"})),
    )
    .create()
    .await?;
// On interaction.completed: client.interactions().get(&id_from_event).await?
# let _ = response;
# Ok(())
# }
```

Verify delivery signatures with the signing secret before trusting a
payload. The API disables a webhook after repeated delivery failures
(`WebhookState::DisabledDueToFailedDeliveries`), so monitor its state.
`examples/webhooks_and_background.rs` shows the whole flow.

### Polling

```rust,no_run
use genai_rs::{Client, InteractionResponse, InteractionStatus};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

async fn poll_until_done(
    client: &Client,
    id: &str,
    deadline: Duration,
) -> Result<InteractionResponse, Box<dyn std::error::Error>> {
    // checked_add, not +, which panics on a deadline too far off.
    let deadline = Instant::now().checked_add(deadline).ok_or("deadline too far off")?;
    let mut delay = Duration::from_secs(2);
    loop {
        let mut wait = delay;
        // Each request gets only the time left, so a stalled connection
        // can't hold the poll past its deadline.
        let left = deadline.saturating_duration_since(Instant::now());
        match timeout(left, client.interactions().get(id)).await {
            Err(_) => return Err("polling deadline exceeded".into()),
            Ok(Ok(response)) => match response.status {
                InteractionStatus::Completed => return Ok(response),
                InteractionStatus::Failed
                | InteractionStatus::Cancelled
                | InteractionStatus::Incomplete
                | InteractionStatus::BudgetExceeded => {
                    return Err(format!("ended as {:?}", response.status).into());
                }
                // InProgress, RequiresAction, and statuses this crate
                // doesn't know yet (InteractionStatus::Unknown): keep polling
                _ => {}
            },
            // A transient failure (a dropped connection, a 429, a 503) does
            // not end the run: poll on, waiting at least as long as the
            // server asked.
            Ok(Err(e)) if e.is_retryable() => {
                wait = e.retry_after().map_or(delay, |asked| asked.max(delay));
            }
            Ok(Err(e)) => return Err(e.into()),
        }
        // Give up now rather than sleep into the deadline. (Comparing
        // durations, not `Instant::now() + wait`, which panics on a
        // Retry-After too large to add.)
        if wait >= deadline.saturating_duration_since(Instant::now()) {
            return Err("polling deadline exceeded".into());
        }
        sleep(wait).await;
        delay = (delay * 2).min(Duration::from_secs(10));
    }
}
```

`examples/deep_research.rs` runs this loop, returning an `Option`: the
response in `Some` once the run completes, and `None` rather than an error
at the deadline, so it can cancel the run. The crate's own
`wait_until_active` polls a file or document the same way
([Reliability](RELIABILITY.md#waiting-for-a-file-or-document)).

| Status | Meaning |
|--------|---------|
| `InProgress` | Still running |
| `Completed` | Finished; read the result |
| `Failed` | Failed |
| `Cancelled` | Cancelled |
| `RequiresAction` | Waiting for input |
| `Incomplete` | Ended before completion (for example a token limit); inspect partial results. On a model that supports continuation (`CONTINUATION_MODEL`) it carries a `continuation_token` to resume the decode |
| `RequiresContinuation` | In the spec, never observed: continuable responses report `Incomplete` |
| `BudgetExceeded` | Deprecated in the spec, never observed: an Antigravity run stopped by its `max_total_tokens` ends `Incomplete` |
| `Queued` | Accepted, not started. In the bindings, never observed: background interactions report `InProgress` from their create response on |

Persist the interaction id as soon as `create()` returns, so a restart can
resume with `client.interactions().get(&id)`. `response.steps` can be non-empty while
the run is still `InProgress`, and `response.output_steps()` folds those
partial results into a history.

### Streaming a background interaction

`client.interactions().stream(&id)` streams a running interaction from
the start; `resume_stream(&id, last_event_id)` resumes after an event. See
[Streaming API](STREAMING_API.md#stream-resume).

```rust,no_run
use futures_util::StreamExt;

# async fn run(client: genai_rs::Client, interaction_id: String) -> Result<(), genai_rs::GenaiError> {
let mut stream = client.interactions().stream(&interaction_id);
while let Some(event) = stream.next().await {
    let event = event?;
    if let Some(text) = event.chunk.delta_text() {
        print!("{text}");
    }
}
// The stream ends after its terminal event and the server's tail, once
// the interaction is stored (see STREAMING_API.md#read-to-the-end).
# Ok(())
# }
```

### Cancellation

`client.interactions().cancel(&id)` stops a background interaction that is still
`InProgress`, and returns it with status `Cancelled`. It errors if the
interaction is not background or has already finished. On
`DEFAULT_ANTIGRAVITY_AGENT` it fails with `400 There was a problem
processing your request` (a server-side bug; see
[Server-side changes](INTERACTIONS_API_GAP.md#server-side-changes-live-2026-10-01)).
