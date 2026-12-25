# genai-rs

[![Crates.io](https://img.shields.io/crates/v/genai-rs.svg)](https://crates.io/crates/genai-rs)
[![Documentation](https://docs.rs/genai-rs/badge.svg)](https://docs.rs/genai-rs)
[![CI](https://github.com/evansenter/genai-rs/actions/workflows/rust.yml/badge.svg)](https://github.com/evansenter/genai-rs/actions/workflows/rust.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.88-blue.svg)](https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A Rust client library for Google's Generative AI (Gemini) API, built on the
[Interactions API](https://aistudio.google.com/docs/interactions-overview.md)
(wire revision **2026-05-20**) — plus an optional native client for Google's
Antigravity local agent runtime.

## Quick Start

```rust,no_run
use genai_rs::Client;

#[tokio::main]
async fn main() -> Result<(), genai_rs::GenaiError> {
    let client = Client::new(std::env::var("GEMINI_API_KEY").unwrap());

    let response = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_text("Explain Rust's ownership model in one sentence.")
        .create()
        .await?;

    println!("{}", response.as_text().unwrap_or_default());
    Ok(())
}
```

`Client` holds a connection pool: build one and reuse it (clones share the
pool), rather than building one per request.

## Features

### Core Capabilities

| Feature | Description |
|---------|-------------|
| **Steps Model** | Interactions API revision 2026-05-20: responses and history as typed `Step`s, per-step usage, typed citation annotations |
| **Streaming** | Real-time step deltas, resumable for background interactions; function-call arguments stream incrementally |
| **Stateful Conversations** | Multi-turn context via `previous_interaction_id`, or stateless step replay with `with_history()` |
| **Function Calling** | Auto-discovery with `#[tool]` macro or manual control |
| **Typed Response Formats** | JSON schema, audio and image output via `with_response_format()` (video is modeled; no model serves it yet) |
| **Thinking Mode** | Model reasoning with configurable depth, thought summaries and signatures |
| **Background + Webhooks** | Background execution, per-request webhook routing, full `/webhooks` resource (CRUD, ping, secret rotation) |
| **Environments & Agents** | `environment` request field plus full `/environments` (CRUD, live-verified) and `/agents` resource clients, with versioned agent templates |
| **Resource clients** | `client.agents()`, `.webhooks()`, `.triggers()`, `.environments()`, `.credentials()`, `.voices()`, `.files()`, `.file_search_stores()`, with paged `.items()` streams |
| **Decisions** | `client.decisions()`: noul (yes/no), choice and score questions about one input (text or media), answered with calibrated probabilities |
| **Scheduled Triggers** | `/triggers` resource: server-side cron interactions that fire with no client process running (CRUD, run-now, execution history; the interaction must target a custom agent) |
| **Multi-Speaker TTS** | `speech_config` list form for multi-voice dialogue |
| **Wire Inspection** | Structured `WireEvent` stream via the `WireInspector` trait; `LOUD_WIRE=1` and `tracing` built-ins |
| **Local Agents** | `antigravity` feature: native client for the Antigravity harness (workspaces, policies, subagents) |

### Built-in Tools

| Tool | Method | Use Case |
|------|--------|----------|
| Google Search | `with_google_search()` | Real-time web grounding |
| Code Execution | `with_code_execution()` | Python sandbox |
| URL Context | `with_url_context()` | Web page analysis |
| Google Maps | `with_google_maps()` | Places and geographic grounding |
| File Search | `add_tool(FileSearchConfig::new(stores))` | Semantic retrieval over your file search stores (`client.file_search_stores()`) |
| Computer Use | `add_tool(ComputerUseConfig::new())` | Browser/desktop actions your code executes |
| Tool Search | `with_tool_search()` | Large function sets: the model loads only the declarations it needs |
| MCP Servers | `add_tool(McpServerConfig::new(name, url))` | Model Context Protocol tools |
| Retrieval | `add_tool(RetrievalConfig::new()...)` | Vertex AI Search / RAG stores (Vertex-only, see below) |

### Multimodal I/O

| Input | Output |
|-------|--------|
| Images, Audio, Video, PDFs | Text, Images, Audio (TTS, incl. multi-speaker), Video (generation config) |

### API coverage and Vertex-gated features

The crate models the 2026-05-20 Interactions API surface as of the last
sweep, with wire shapes verified live against the Gemini API. That is a
point-in-time claim, not a completeness guarantee — see
[the gap analysis](docs/INTERACTIONS_API_GAP.md) for what the most recent
sweep found and what is still open. A few knobs are **modeled but
gated to Vertex AI** and rejected by the Gemini API today: the Retrieval
tool, `DeepResearchConfig::with_bigquery_tool()`, a few `safety_settings`
values, and video `gcs_uri` delivery. The dated live-verification record
is in two places: [docs/INTERACTIONS_API_GAP.md](docs/INTERACTIONS_API_GAP.md)
for what the API accepts and does, and
[docs/ENUM_WIRE_FORMATS.md](docs/ENUM_WIRE_FORMATS.md) for the wire shapes.

## Installation

```toml
[dependencies]
genai-rs = "0.17"
tokio = { version = "1.0", features = ["full"] }

# For the #[tool] macro
genai-rs-macros = "0.17"

# Optional
futures-util = "0.3"     # For streaming
```

`#[tool]` needs nothing beyond these two crates — no `serde_json`
dependency, and no trait import at the expansion site.

Writing a **manual** `CallableFunction` impl instead (the `ToolService`
path) needs `serde_json = "1.0"` as a direct dependency, since its `call`
signature names `serde_json::Value`. `call` returns a boxed future
(`FunctionFuture`), so no `async-trait` is needed.

**Requirements:** Rust 1.88+ (edition 2024), [Gemini API key](https://ai.dev/)

**TLS note:** the crate uses rustls and (as of reqwest 0.13) verifies
certificates against the **OS trust store**. Minimal containers
(scratch/distroless) need a CA bundle installed.

## Examples

Runnable examples (each one runs against the live API and exits 0):

```bash
export GEMINI_API_KEY=your-key
cargo run --example simple_interaction
```

**Quick Reference:**

| I want to... | Example |
|--------------|---------|
| Make my first API call | `simple_interaction` |
| Stream responses | `streaming` |
| Use function calling | `auto_function_calling` |
| Multi-turn conversations | `stateful_interaction` |
| Generate images | `image_generation` |
| Text to speech | `text_to_speech` |
| Get structured JSON | `structured_output` |
| Route results to webhooks | `webhooks_and_background` |
| Ground answers in my documents | `file_search` |
| Run a local agent on my repo | `repo_auditor` (requires `--features antigravity`) |
| Implement retry logic | `retry_with_backoff` |

See [Examples Index](docs/EXAMPLES_INDEX.md) for the complete categorized list.

## Usage Highlights

### Streaming

```rust,no_run
use futures_util::StreamExt;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let mut stream = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Write a haiku about Rust.")
    .create_stream();

while let Some(event) = stream.next().await {
    // delta_text() extracts text from StreamChunk::StepDelta events
    if let Some(text) = event?.chunk.delta_text() {
        print!("{text}");
    }
}
# Ok(())
# }
```

### Function Calling with `#[tool]`

```rust,no_run
use genai_rs_macros::tool;

/// Gets the weather for a city.
#[tool(location(description = "City name, e.g. Tokyo"))]
fn get_weather(location: String) -> String {
    format!(r#"{{"location": "{location}", "temp": 72, "conditions": "sunny"}}"#)
}

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let result = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What's the weather in Tokyo?")
    .add_function(get_weather_declaration())
    .create_with_auto_functions()
    .await?;
# let _ = result;
# Ok(())
# }
```

### Stateful Conversations

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
// First turn (enable storage for multi-turn)
let r1 = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_system_instruction("You are a helpful assistant.")
    .with_text("My name is Alice.")
    .with_store_enabled()
    .create().await?;

// Continue conversation (r1.id is Option<String>)
let r2 = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_previous_interaction(r1.id.as_ref().expect("stored interactions have IDs"))
    .with_text("What's my name?")  // Remembers: Alice
    .create().await?;
# let _ = r2;
# Ok(())
# }
```

For stateless deployments, replay history as steps — `output_steps()`
preserves the `signature` fields the API requires on replay:

```rust,no_run
use genai_rs::Step;

# async fn run(client: genai_rs::Client, r1: genai_rs::InteractionResponse) -> Result<(), genai_rs::GenaiError> {
let mut history = vec![Step::user_text("My name is Alice.")];
history.extend(r1.output_steps());  // replay model output verbatim

let r2 = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_history(history)
    .with_text("What's my name?")
    .create().await?;
# let _ = r2;
# Ok(())
# }
```

### Thinking Mode

```rust,no_run
use genai_rs::ThinkingLevel;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_thinking_level(ThinkingLevel::High)
    .with_text("What's 15% of 847?")
    .create().await?;

if response.has_thoughts() {
    println!("Model used {} thought blocks", response.step_summary().thought_count);
}
# Ok(())
# }
```

### Background Execution + Webhook Routing

```rust,no_run
use genai_rs::{Webhook, WebhookConfig, WebhookEvent};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
// Register a managed webhook once...
let webhook = client.webhooks().create(&Webhook::new(
    "https://example.com/hooks/genai",
    vec![WebhookEvent::InteractionCompleted, WebhookEvent::InteractionFailed],
)).await?;

// ...then route long-running interactions to it (background required)
let response = client.interaction()
    .with_agent(genai_rs::DEFAULT_DEEP_RESEARCH_AGENT)
    .with_text("Research the history of the Rust programming language.")
    .with_background(true)
    .with_webhook_config(WebhookConfig::new().with_uris(vec![webhook.uri.clone()]))
    .create().await?;
# let _ = response;
# Ok(())
# }
```

### Build & Execute (for Retries)

```rust,no_run
use genai_rs::InteractionRequest;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
// Build request without executing (Clone + Serialize)
let request: InteractionRequest = client.interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Hello!")
    .build()?;

// Execute separately - enables retry loops
let response = client.execute(request.clone()).await?;

// On error, check if retryable: error.is_retryable()
# let _ = response;
# Ok(())
# }
```

See [`retry_with_backoff`](examples/retry_with_backoff.rs) for a complete retry example using the `backon` crate.

## Local Agents (Antigravity)

The `antigravity` feature (off by default) adds a **native Rust client for
Google's Antigravity `localharness` agent runtime** — the same harness behind
the hosted Antigravity agent (`DEFAULT_ANTIGRAVITY_AGENT`), running locally with your
workspaces, your tools, and Rust-side policy enforcement. The harness binary
executes the agent loop (shell, file edits, search, MCP, subagents); this
crate speaks its protocol directly, with no Python in the loop:

```rust,no_run
# #[cfg(feature = "antigravity")]
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
use genai_rs::antigravity::{AntigravityAgent, policy};

let agent = AntigravityAgent::builder()
    .with_api_key(std::env::var("GEMINI_API_KEY")?)
    .with_model(genai_rs::DEFAULT_MODEL)
    .add_workspace("/path/to/repo")
    .add_policy(policy::deny_all())          // policies evaluated in Rust,
    .add_policy(policy::allow("view_file"))  // before the agent's tool calls
    .spawn()
    .await?;

let response = agent.chat("Summarize the layout of this repo.").await?;
println!("{}", response.text());

agent.shutdown().await?;
# Ok(())
# }
```

Policies, hooks and workspace containment gate the agent's tool calls and
its subagents'.

The same `#[tool]` functions work in both modes, and `LOUD_WIRE=1` covers
harness sessions too. Setup (`pip install google-antigravity==0.1.24`),
capabilities, policies/hooks, MCP servers, subagents, triggers and timers,
turns the agent starts itself, running several agents, and session resume are
covered in [docs/ANTIGRAVITY.md](docs/ANTIGRAVITY.md).

Ten runnable examples live in
[`examples/antigravity/`](examples/antigravity/) — grouped there the way
`src/antigravity/` is, since they all need the feature and the harness
binary. Start with [`agent.rs`](examples/antigravity/agent.rs); see
[`repo_auditor`](examples/antigravity/repo_auditor/) for a complete
agentic code-review application with subagents and a structured report.

## Documentation

### Guides

| Guide | Description |
|-------|-------------|
| [Examples Index](docs/EXAMPLES_INDEX.md) | All examples, categorized |
| [Function Calling](docs/FUNCTION_CALLING.md) | `#[tool]` macro, ToolService, manual execution |
| [Conversations](docs/CONVERSATIONS.md) | Stateful/stateless, what carries over between turns, replaying history |
| [Streaming API](docs/STREAMING_API.md) | Stream types, resume, auto-functions |
| [Multimodal](docs/MULTIMODAL.md) | Images, audio, video, PDFs |
| [Output Modalities](docs/OUTPUT_MODALITIES.md) | Image generation, text-to-speech |
| [Thinking Mode](docs/THINKING_MODE.md) | Reasoning depth, thought signatures |
| [Built-in Tools](docs/BUILT_IN_TOOLS.md) | Google Search, code execution, URL context, Maps |
| [Configuration](docs/CONFIGURATION.md) | Client options, generation config |
| [Antigravity](docs/ANTIGRAVITY.md) | Local agent harness: setup, policies, subagents |
| [Agents & Background](docs/AGENTS_AND_BACKGROUND.md) | Hosted agents, long-running tasks, polling |

### Reference

| Document | Description |
|----------|-------------|
| [Builder API](docs/BUILDER_API.md) | Method naming conventions, validation |
| [Resources](docs/RESOURCES.md) | Resource handles, list paging, Python-to-Rust and old-to-new method maps |
| [Error Handling](docs/ERROR_HANDLING.md) | Error types, recovery patterns |
| [Reliability](docs/RELIABILITY.md) | Retries, timeouts, cancellation, service tiers |
| [Logging Strategy](docs/LOGGING_STRATEGY.md) | Log levels, `LOUD_WIRE` debugging |
| [Enum Wire Formats](docs/ENUM_WIRE_FORMATS.md) | Verified wire formats with their dates, Unknown variants |
| [API Gap Analysis](docs/INTERACTIONS_API_GAP.md) | Coverage tracker, dated live behavior, Vertex-only findings |
| [Testing Guide](docs/TESTING.md) | Test strategies, assertions |
| [API Reference](https://docs.rs/genai-rs) | Generated API documentation |

### Project

| Document | Description |
|----------|-------------|
| [Decisions](DECISIONS.md) | Why the library is shaped the way it is |
| [Contributing](CONTRIBUTING.md) | Setup, the quality gate, review checklist |
| [Changelog](CHANGELOG.md) | Release history and migration notes |

### External Resources

| Resource | Description |
|----------|-------------|
| [Interactions API Reference](https://aistudio.google.com/api-reference/interactions-api.md) | Official API specification |
| [Interactions API Guide](https://aistudio.google.com/docs/interactions-overview.md) | Usage patterns |
| [Function Calling Guide](https://aistudio.google.com/docs/function-calling.md) | Google's function calling docs |

## Debugging & Wire Inspection

```bash
# Wire-level request/response logging (colored, secrets redacted); works with any example
LOUD_WIRE=1 cargo run --example simple_interaction
```

`RUST_LOG` takes effect only in a program that installs a `tracing`
subscriber, which the examples don't. In your application, call
`tracing_subscriber::fmt().with_env_filter(EnvFilter::from_default_env()).init()`;
then `RUST_LOG=genai_rs=debug` shows library logs, and registering
`wire::TracingForwarder` routes wire events to the `genai_rs::wire` target.

For programmatic capture (snapshot tests, bug reports), implement the
`WireInspector` trait and register it with
`ClientBuilder::add_wire_inspector()` — inspectors receive structured
`WireEvent`s (requests, response bodies, SSE frames, harness WebSocket
traffic) with per-client correlation ids. Bodies reach custom inspectors
unredacted, except a message an Antigravity session sends its harness, whose
secrets are redacted first; only the built-in `LOUD_WIRE` and tracing printers
redact secrets.
See [Logging Strategy](docs/LOGGING_STRATEGY.md) for details.

## Forward Compatibility

This library follows the [Evergreen philosophy](https://github.com/google-deepmind/evergreen-spec): unknown API types deserialize into `Unknown` variants instead of failing. Always include wildcard arms:

```rust,no_run
# use genai_rs::Step;
# fn show(step: &Step) {
match step {
    Step::ModelOutput { content, .. } => { /* text, images, ... */ }
    Step::FunctionCall { name, .. } => println!("call: {name}"),
    _ => {}  // Handles future variants gracefully
}
# }
```

## Testing

```bash
make test      # Unit tests (uses cargo-nextest)
make test-all  # Full integration suite (requires GEMINI_API_KEY)
```

## Project Structure

```text
genai-rs/           # Main crate: Client, InteractionBuilder, types
genai-rs-macros/    # Procedural macro for #[tool]
docs/               # Guides
examples/           # Runnable examples
```

## Contributing

**First clone?** `./scripts/setup-dev.sh` enables the mold linker if you have
it installed, and is a no-op otherwise. Optional — it only affects build
speed — but it is the one setup step that is not `cargo`.

Contributions welcome! Please read:

- [CONTRIBUTING.md](CONTRIBUTING.md) - Setup, the quality gate, review checklist
- [DECISIONS.md](DECISIONS.md) - Why the crate is shaped the way it is
- [CHANGELOG.md](CHANGELOG.md) - Version history and migration guides
- [SECURITY.md](SECURITY.md) - Security policy and reporting

## Troubleshooting

Common issues and solutions are documented in [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

**Quick fixes:**
- **"API key not valid"** - Check `GEMINI_API_KEY` is set
- **"Model not found"** - Use `genai_rs::DEFAULT_MODEL` rather than a hand-typed id
- **Functions not executing** - Use `create_with_auto_functions()`
- **TLS errors in minimal containers** - Install a CA bundle (OS trust store is used since reqwest 0.13)

## License

[MIT](LICENSE)
