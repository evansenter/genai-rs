# Function Calling Guide

Function calling lets the model ask your code to run. `genai-rs` offers three
ways to provide functions:

| Approach | Registration | State | Execution | Best for |
|----------|-------------|-------|-----------|----------|
| `#[tool]` macro | Compile-time, global registry | Stateless | Auto or manual | Simple functions |
| `ToolService` | Runtime, per request | Stateful (DB pools, clients, config) | Auto or manual | Dependency injection |
| `FunctionDeclaration` + your own loop | Runtime | Anything | Manual | Custom execution: rate limits, caching, per-call timeouts |

Server-side tools (Google Search, code execution, URL context, ...) are a
different mechanism; see [Built-in Tools](BUILT_IN_TOOLS.md).

## The `#[tool]` macro

```rust,no_run
use genai_rs_macros::tool;

/// Gets the current weather for a city
#[tool(city(description = "The city to get weather for"))]
fn get_weather(city: String) -> String {
    // In production, call a weather API
    format!(r#"{{"city": "{}", "temp": "22°C"}}"#, city)
}

/// Gets current time in a timezone
#[tool(timezone(description = "Timezone like UTC, PST, EST"))]
fn get_time(timezone: String) -> String {
    format!(r#"{{"timezone": "{}", "time": "14:30"}}"#, timezone)
}

// Note what is *not* imported: `#[tool]` needs no `serde_json` dependency
// and no `CallableFunction` in scope. This snippet
// is compiled as a doctest, so it is the in-repo proof of that, alongside
// `tests/ui/pass_no_consumer_imports.rs`.
//
// The generated free function avoids the trait import too. Calling
// `GetWeatherCallable.declaration()` in method position also works, but
// then `use genai_rs::CallableFunction;` is required — for that call, not
// for the macro.
let _declaration = get_weather_declaration();
```

For `fn get_weather`, the macro generates:

1. A `FunctionDeclaration`. The doc comment becomes the function description,
   and `name(description = "...")` attributes describe the parameters.
2. A callable type, `GetWeatherCallable`, registered in the global function
   registry (via `inventory`).
3. `get_weather_declaration()`, a free function returning the declaration.

**Parameters.** `String` maps to a JSON-schema `string`; integer types to
`integer`; `f32`/`f64` to `number`; `bool` to `boolean`; `Vec<T>` to `array`;
anything else to `object`. `Option<T>` parameters are optional; all others are
required. Constrain values with `enum_values`:

```rust,no_run
# use genai_rs_macros::tool;
/// Gets the current weather for a city
#[tool(
    city(description = "City name"),
    unit(description = "Temperature unit", enum_values = ["celsius", "fahrenheit"])
)]
fn get_weather(city: String, unit: Option<String>) -> serde_json::Value {
    serde_json::json!({"city": city, "unit": unit.unwrap_or_else(|| "celsius".into())})
}
# let _ = get_weather_declaration();
```

`async fn` works too; the generated callable awaits it.

**Return values.** The return value is serialized with `serde_json`. A JSON
object is sent as-is; anything else is wrapped as `{"result": <value>}`. So a
`String` containing JSON reaches the model as a string, and a `Result` arrives
as `{"Ok": ...}` / `{"Err": ...}`. For structured data, return a
`serde_json::Value` or a `Serialize` type. For errors, return an object with an
`error` key. Details and the other error cases are in
[Error Handling](ERROR_HANDLING.md#function-calling-errors).

## Automatic execution: `create_with_auto_functions()`

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let result = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What's the weather in Tokyo?")
    .create_with_auto_functions()
    .await?;

for exec in &result.executions {
    println!("{}({}) -> {} in {:?}", exec.name, exec.args, exec.result, exec.duration);
}
println!("{}", result.response.as_text().unwrap_or_default());
# Ok(())
# }
```

How the loop behaves:

- **Discovery.** `ToolService` functions are always declared, alongside any
  tools you set (a name already declared is not added twice). The global
  `#[tool]` registry is consulted only when **no** tools are set. Then every
  registered function is declared, and a service function shadows a registry
  function with the same name. So once you set any tool (`add_function()`,
  `with_google_search()`, ...), registry functions are declared only if you
  add them. Registered functions are still executed when called, so
  `add_function(get_weather_declaration())` is how you restrict the model to
  a subset.
- **Rounds.** Each round sends the request, executes the function calls it
  gets back, and sends the results, chained by `previous_interaction_id`. The
  whole request, including tools, system instruction and generation config,
  is reused every round. That is why the loop requires storage: it returns
  `InvalidInput` with `with_store_disabled()`.
- **Limit.** The default is 5 rounds (`with_max_function_call_loops(n)` to
  change it). On hitting the limit the loop returns the partial
  `AutoFunctionResult` with `reached_max_loops: true` rather than an error.
- **Errors.** Function failures are sent to the model as results (see
  [Error Handling](ERROR_HANDLING.md#function-calling-errors)). An API error
  ends the loop with that error; nothing is retried (see
  [Reliability](RELIABILITY.md#the-auto-function-loop)).
- **Timeouts.** `with_timeout()` applies to each API call, not to the whole
  run or to function execution.

The streaming variant, `create_stream_with_auto_functions()`, is covered in
[Streaming API](STREAMING_API.md#auto-function-streaming).

## `ToolService` for stateful functions

Implement `CallableFunction` for each tool that needs state, and return them
from a `ToolService`. `call` returns a `FunctionFuture`, a boxed future:
write its body as `Box::pin(async move { ... })`. Implementing the trait by
hand needs `serde_json` as a direct dependency, for `Value`.

```rust,no_run
use genai_rs::{CallableFunction, FunctionDeclaration, FunctionFuture, ToolService};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

struct NextTicket {
    counter: Arc<AtomicU64>,
}

impl CallableFunction for NextTicket {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("next_ticket")
            .with_description("Allocate the next support ticket number")
            .build()
    }

    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async move { Ok(json!({"ticket": self.counter.fetch_add(1, Ordering::SeqCst)})) })
    }
}

struct Tickets {
    counter: Arc<AtomicU64>,
}

impl ToolService for Tickets {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        vec![Arc::new(NextTicket { counter: self.counter.clone() })]
    }
}

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let service = Arc::new(Tickets { counter: Arc::new(AtomicU64::new(1)) });

let result = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Open a support ticket for me")
    .with_tool_service(service.clone()) // share one instance across requests
    .create_with_auto_functions()
    .await?;
println!("{}", result.response.as_text().unwrap_or_default());
# Ok(())
# }
```

For a failure the model should see, return
`Err(FunctionError::ExecutionError(Box::new(e)))`. The loop sends it as
`{"error": "Function execution error: ..."}`: `e` and each cause below
it. The `FunctionError`'s own `Display` is `Function execution error`
alone, with `e` as its `source()`.

## Manual function handling

Use `create()` and run the loop yourself when you need control over
execution, or when storage is disabled.

Function calls arrive as `Step::FunctionCall { id, name, arguments, .. }` steps,
and `response.pending_function_calls()` returns the ones still waiting for a
result as `FunctionCallInfo { id, name, args }`. (`function_calls()` returns
every call, including MCP calls the server ran and answered in the same
response.) Send results back as `Step::function_result(name, call_id, result)`,
where `result` is any `Into<FunctionResultPayload>` (a `serde_json::Value`,
`&str`, `String`, or `Vec<Content>`; a `Value` that is not a string or object
is sent as `{"result": value}`):

```rust,no_run
use genai_rs::{Client, FunctionDeclaration, Step};
use serde_json::json;

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
# let client = Client::new("api-key".to_string());
# fn execute_my_function(_name: &str, _args: &serde_json::Value) -> serde_json::Value {
#     json!({"temp": "22C"})
# }
// Define declarations (schemas only)
let get_weather = FunctionDeclaration::builder("get_weather")
    .with_description("Get weather for a city")
    .add_parameter("city", json!({"type": "string"}))
    .with_required(vec!["city".to_string()])
    .build();

// Initial request
let mut response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What's the weather in Tokyo?")
    .add_functions(vec![get_weather])
    .create()  // NOT create_with_auto_functions
    .await?;

// Manual execution loop
while !response.pending_function_calls().is_empty() {
    let mut results = Vec::new();

    for call in response.pending_function_calls() {
        // YOUR execution logic here
        let result = execute_my_function(call.name, call.args);

        results.push(Step::function_result(
            call.name,
            call.id,  // Required; correlates the result to its call
            result,
        ));
    }

    // Send results back as function_result steps
    response = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_previous_interaction(response.id.as_ref().unwrap())
        .with_history(results)
        .create()
        .await?;
}

// Final text response
println!("{}", response.as_text().unwrap());
# Ok(())
# }
```

For a failed execution, `Step::function_result_error(name, call_id, result)`
sets `is_error: true` on the step. A real loop should also cap its iterations.

The API sometimes names a call `default_api:<name>` (on the second user
turn of a non-streamed chain; see
[Server-side changes](INTERACTIONS_API_GAP.md#server-side-changes-live-2026-10-01)).
Match your function on the part after `default_api:`, and send the result
back under `call.name` as it arrived. The auto-function loops do both.

- **Tools on result turns.** Tools are not inherited across turns (see
  [Conversations](CONVERSATIONS.md#what-carries-over-between-turns)). A turn
  that only sends function results may omit them; the API accepts that
  (`test_parallel_function_calls`). Resending them is fine too.
- **Parallel calls.** The model may return several calls in one response
  (each with a distinct `id`). Run them concurrently if you like, and send one
  `function_result` step per call in a single request. Results are matched by
  `call_id`, not position: the parallel-call test sends them back reversed.
- **Chained calls.** When one call's output feeds another, the model makes
  the second call in a later round, after seeing the first result. The loop
  above handles that with no extra code.

### Without server storage

With `with_store_disabled()` there is no `previous_interaction_id` to chain
on, so you resend the whole conversation each round. Extend it with
`output_steps()`, which keeps the `signature` on each `function_call` step
that the API requires on replay, then append your results:

```rust,no_run
use genai_rs::{FunctionDeclaration, Step};
use serde_json::json;

# async fn run(client: genai_rs::Client, tools: Vec<FunctionDeclaration>) -> Result<(), genai_rs::GenaiError> {
# fn execute(_name: &str, _args: &serde_json::Value) -> serde_json::Value { json!({"ok": true}) }
let mut history = vec![Step::user_text("What's the weather in Tokyo?")];

for _round in 0..5 {
    let response = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_history(history.clone())
        .add_functions(tools.clone())
        .with_store_disabled()
        .create()
        .await?;

    // Replay the model's steps verbatim (thoughts and function calls, with signatures)
    history.extend(response.output_steps());

    let calls = response.function_calls();
    if calls.is_empty() {
        println!("{}", response.as_text().unwrap_or_default());
        break;
    }
    for call in calls {
        history.push(Step::function_result(call.name, call.id, execute(call.name, call.args)));
    }
}
# Ok(())
# }
```

`examples/real_world/multi_turn_agent_manual_stateless` is a complete agent
built this way. [Conversations](CONVERSATIONS.md#replay-model-output-verbatim)
covers replaying history in general.

## `FunctionDeclaration` builder

```rust
use genai_rs::FunctionDeclaration;
use serde_json::json;

let declaration = FunctionDeclaration::builder("search_products")
    .with_description("Search for products by query")
    .add_parameter("query", json!({"type": "string", "description": "Search query"}))
    .add_parameter("limit", json!({"type": "integer", "description": "Max results (1-100)"}))
    .add_parameter("category", json!({"type": "string", "enum": ["books", "music", "games"]}))
    .with_required(vec!["query".to_string()])
    .build();

assert_eq!(declaration.name(), "search_products");
```

Each `add_parameter()` value is a JSON-schema fragment, so nested objects and
arrays work as in JSON Schema.

## Many functions: tool search

Every declaration costs input tokens on every request. Mark functions
`with_defer_loading(true)` and add `with_tool_search()`, and they stay out of
the prompt: the model searches them server-side and loads only the ones it
needs.

```rust,no_run
use genai_rs::{FunctionDeclaration, Step};

# async fn run(client: genai_rs::Client, tools: Vec<FunctionDeclaration>) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What's the weather in Tokyo?")
    .with_tool_search()
    .add_functions(tools.into_iter().map(|tool| tool.with_defer_loading(true)))
    .create()
    .await?;

for step in &response.steps {
    if let Step::ToolSearchCall { function_names, .. } = step {
        println!("loaded {function_names:?}");
    }
}
for call in response.function_calls() {
    println!("call {}", call.name);
}
# Ok(())
# }
```

The calls that follow are ordinary function calls, answered by your loop or
by `create_with_auto_functions()`. Three rules:

- Add the deferred functions yourself, `#[tool]` ones included:
  `.add_function(GetWeatherCallable.declaration().with_defer_loading(true))`.
  Setting any tool, this one included, stops the auto-function loop from
  declaring the `#[tool]` registry on its own. A `ToolService`'s functions are
  still declared, deferred only if their own declaration says so.
- Send `with_tool_search()` and the same functions on **every** turn. The API
  refuses a turn that continues a search without them.
- In stateless history, replay the `ToolSearchCall` and `ToolSearchResult`
  steps unchanged, as `output_steps()` does.

An MCP server's tools can be deferred with
`McpServerConfig::with_defer_loading(true)`. To run the search in your own
code, add a `Tool::ToolSearch` with `ToolSearchExecution::Client` and a name:
the model calls that function, and you answer with an ordinary
`Step::function_result()`.

## Adding a function mid-conversation

`with_system_input(SystemInput::new().add_function(f))` makes a function
callable from this turn on, and `.remove_function(name)` takes one away,
without resending `tools`. See
[Conversations](CONVERSATIONS.md#changing-instructions-or-functions-mid-conversation).

The auto-function loops run an added function when it is a `#[tool]` function
or one of the `ToolService`'s, and do not declare it a second time.

The API refuses a chained turn that has a system input unless its `tools` are
the previous turn's. So when a turn has both `with_previous_interaction()` and
a system input, and you set no tools, the loops do not discover functions.
They read the previous interaction (one extra GET, in this combination only)
and send its `tools` unchanged, built-in ones included:

- Every `#[tool]` and `ToolService` function can still run, but the model
  knows only of those that the previous turn declared or that a system input
  added. If the previous turn declared none, add the ones you want with
  `add_function()`.
- If you do set tools on such a turn, send exactly the previous turn's, in the
  same order. With a `ToolService`, include its functions among them: the loop
  declares any that are missing, which is a change.

## Function calling modes

| Mode | Model behavior | Wire value |
|------|---------------|------------|
| `FunctionCallingMode::Auto` (default) | Decides whether to call | `"auto"` |
| `FunctionCallingMode::Any` | Must call a function | `"any"` |
| `FunctionCallingMode::None` | Cannot call functions | `"none"` |
| `FunctionCallingMode::Validated` | Schema adherence for both calls and text | `"validated"` |

`with_function_calling_mode()` is a convenience over the underlying
`generation_config.tool_choice` union, which is `Option<ToolChoice>`:

- `ToolChoice::Mode(FunctionCallingMode)` serializes as a plain lowercase string
  (e.g., `"auto"`)
- `ToolChoice::AllowedTools { allowed_tools, extra }` serializes as
  `{"allowed_tools": {"mode": ..., "tools": [...]}}` and restricts the model to a
  named subset of the declared tools (`extra` keeps any key beside
  `allowed_tools` a stored interaction serves back)

```rust,no_run
use genai_rs::{AllowedTools, Client, FunctionCallingMode, ToolChoice};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
# let client = Client::new("api-key".to_string());
// Set the union directly
let builder = client.interaction()
    .with_tool_choice(ToolChoice::Mode(FunctionCallingMode::Auto));

// Restrict to a subset of tools (convenience method)
let builder = client.interaction()
    .with_allowed_tools(vec!["get_weather".to_string()]);

// Restrict to a subset AND force a call among them
let builder = client.interaction()
    .with_tool_choice(ToolChoice::allowed_tools(
        Some(FunctionCallingMode::Any),
        vec!["get_weather".to_string(), "get_time".to_string()],
    ));

// Equivalent, via the AllowedTools builder
let builder = client.interaction()
    .with_tool_choice(ToolChoice::from(
        AllowedTools::new(vec!["get_weather".to_string()])
            .with_mode(FunctionCallingMode::Any),
    ));
# let _ = builder;
# Ok(())
# }
```

`with_allowed_tools(Vec<String>)` sets the `AllowedTools` form of
`tool_choice`, keeping any mode set before it.

## Streaming function-call arguments

When streaming, a call's arguments arrive as JSON text in one
`StepDelta::ArgumentsDelta`, whole. With
`with_stream_function_call_arguments(true)` they arrive in pieces as the model
writes them (see
[Arguments in pieces](STREAMING_API.md#arguments-in-pieces)). Either way
`StreamChunk::Completed { interaction, .. }` has them assembled and parsed, so
`interaction.function_calls()` works after streaming exactly as it does after
`create()`.

## Examples

| Example | Demonstrates |
|---------|-------------|
| `auto_function_calling` | `#[tool]` macro, auto-discovery, modes |
| `tool_service` | Stateful functions, dependency injection |
| `manual_function_calling` | Manual loop, parallel calls via `join_all`, dependent calls across rounds |
| `streaming_auto_functions` | Streaming with auto execution |
| `tool_search` | Deferred functions, loaded by a server-side search |

```bash
cargo run --example <name>
```

## Related

- [Conversations](CONVERSATIONS.md): multi-turn state, what carries over between turns, replaying history
- [Error Handling](ERROR_HANDLING.md#function-calling-errors): what the model receives when a function fails
- [Streaming API](STREAMING_API.md): streaming with functions
