# Built-in Tools Guide


| Tool | Purpose | Who executes |
|------|---------|--------------|
| Google Search | Real-time web data | API |
| Code Execution | Run Python code | API (sandbox) |
| URL Context | Fetch and analyze URLs | API |
| File Search | Semantic search over file search stores | API |
| Google Maps | Place and location data | API |
| MCP Servers | Calls to a remote MCP server | API |
| Tool Search | A search over your deferred functions ([guide](FUNCTION_CALLING.md#many-functions-tool-search)) | API |
| Computer Use | Browser/desktop automation | **Your code**: the model emits `function_call` steps and your loop performs them |
| Retrieval | Vertex AI Search, RAG Store, Exa.ai, Parallel.ai | **Vertex-only**: rejected by the Gemini API |

Apart from Computer Use, these run on Google's side, unlike
[function calling](FUNCTION_CALLING.md), where your code executes the
functions.

Enable a tool with its shortcut (`with_google_search()`, `with_code_execution()`,
`with_url_context()`, `with_google_maps()`, `with_tool_search()`) or, for tools with options, with
`add_tool(<Config>)`. Calling a shortcut again replaces that tool's earlier
entry.

**Where tool activity appears.** Tool activity arrives as step variants in
`response.steps`: `Step::GoogleSearchCall` / `GoogleSearchResult`,
`CodeExecutionCall` / `CodeExecutionResult`, `UrlContextCall` /
`UrlContextResult`, `GoogleMapsCall` / `GoogleMapsResult`, and so on. MCP is
the exception (see [MCP Servers](#mcp-servers)). The response helpers below
iterate those steps for you. Grounding shows up as inline `Annotation`
citations, and `usage.grounding_tool_count` counts it per tool.

## Google Search

Ground responses in real-time web data.

### Basic Usage

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What are the latest Rust 2024 features?")
    .with_google_search()
    .create()
    .await?;

// Access the response text
println!("{}", response.as_text().unwrap());

// Check if grounded with search
if response.has_google_search_calls() {
    // Get search queries used
    for query in response.google_search_calls() {
        println!("Searched: {}", query);
    }

    // Sources arrive as citations on the answer; the result items carry
    // only a rendering of the search suggestions.
    for annotation in response.all_annotations() {
        println!("Source: {}", annotation.source().unwrap_or("<none>"));
    }
}
# Ok(())
# }
```

### Search Types

Restrict or extend the kinds of search performed with `GoogleSearchConfig`:

```rust,no_run
use genai_rs::{GoogleSearchConfig, SearchType};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_IMAGE_MODEL)
    .with_text("Find a photo of the Eiffel Tower at night and describe it")
    .add_tool(GoogleSearchConfig::new().with_search_types(vec![
        SearchType::WebSearch,
        SearchType::ImageSearch,  // wire: "image_search"; some models only
    ]))
    .create()
    .await?;
# let _ = response;
# Ok(())
# }
```

| Variant | Wire value | On the Gemini API |
|---------|-----------|-------------------|
| `SearchType::WebSearch` | `web_search` | Every model |
| `SearchType::ImageSearch` | `image_search` | Some models: `DEFAULT_IMAGE_MODEL` takes it, `DEFAULT_MODEL` answers 400 |
| `SearchType::EnterpriseWebSearch` | `enterprise_web_search` | Rejected as Vertex-only (400) |

What each was observed to do is under SearchType in
`docs/ENUM_WIRE_FORMATS.md`.

### With Annotations (Citations)

Annotations are a discriminated union (`UrlCitation`, `FileCitation`, `PlaceCitation`, plus an `Unknown` fallback). Use the accessor methods rather than matching fields directly:

```rust,no_run
# fn show(response: &genai_rs::InteractionResponse) {
if response.has_annotations() {
    let text = response.all_text();
    for annotation in response.all_annotations() {
        if let Some(span) = annotation.extract_span(&text) {
            println!(
                "'{}' sourced from: {}",
                span,
                annotation.source().unwrap_or("<no source>")
            );
        }
    }
}
# }
```

**Example**: `cargo run --example google_search` (also streams).

## Code Execution

Runs Python in a sandbox.

### Basic Usage

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Calculate the first 20 Fibonacci numbers")
    .with_code_execution()
    .create()
    .await?;

// Check for code execution
if response.has_code_execution_calls() {
    // Get the code that was executed
    for call in response.code_execution_calls() {
        println!("Code:\n{}", call.code);
        println!("Language: {}", call.language);  // prints "python"
    }

    // Get execution results
    for result in response.code_execution_results() {
        if result.is_error {
            println!("Error: {}", result.result);
        } else {
            println!("Output: {}", result.result);
        }
    }
}
# Ok(())
# }
```

Code execution appears in `response.steps` as `Step::CodeExecutionCall { id, language, code, .. }` followed by `Step::CodeExecutionResult { call_id, result, is_error, .. }`. The `CodeExecutionLanguage` wire format is lowercase (`"python"`).

`result` is a `CodeExecutionOutput`: the program's output as a string, which
is what the Gemini API sends, or as content blocks, which the bindings also
allow. `result.text()` reads either form as text, and `Display` prints it.
Replayed in stateless history, either form reaches the model.
A plot or file the code makes is not in `result`: it arrives as an image or
text block in the `model_output` step that follows (see Code execution in
[ENUM_WIRE_FORMATS.md](ENUM_WIRE_FORMATS.md#code-execution)).

`response.successful_code_output()` returns the first non-error result.
The models run Python (`CodeExecutionLanguage::Python`); the spec's `Bash`
is modeled but has not been seen.

**Example**: `cargo run --example code_execution`

## URL Context

Fetches the URLs in the prompt.

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Summarize this article: https://example.com/article")
    .with_url_context()
    .create()
    .await?;

// URLs the tool fetched
for url in response.url_context_call_urls() {
    println!("Fetched: {}", url);
}

// Per-URL fetch status
for result in response.url_context_results() {
    for item in result.items {
        println!("URL: {} - status: {}", item.url, item.status);
    }
}
# Ok(())
# }
```

Each `UrlContextResultItem` has a `status` string. The known values are
`"success"`, `"error"`, `"paywall"` and `"unsafe"`, and `item.is_success()`
checks for the first. A page the tool could not fetch shows up as a
non-success `status`, not as an error.

**Example**: `cargo run --example url_context`

## Computer Use

Browser, mobile or desktop automation, configured with `ComputerUseConfig`.
The model emits its actions as `function_call` steps, and **your** loop
performs them against a browser or device and returns the results.

```rust,no_run
use genai_rs::ComputerUseConfig;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let config = ComputerUseConfig::new()
    // Operating environment: "browser" (default), "mobile", or "desktop"
    .with_environment("browser")
    // Disable specific predefined functions for safety
    .with_excluded_predefined_functions(vec!["submit_form".to_string(), "download_file".to_string()])
    // Detect prompt injection attempts in page content
    .with_prompt_injection_detection(true)
    // Opt out of specific safety policies (use with care)
    .with_disabled_safety_policies(vec!["financial_transactions".to_string()]);

let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Search for Rust tutorials")
    .add_tool(config)
    .create()
    .await?;
# let _ = response;
# Ok(())
# }
```

`ComputerUseConfig::new()` defaults to the `"browser"` environment. It runs
on a standard API key; the first action comes back as a `function_call` with
the interaction in `requires_action` (Computer Use in
`docs/ENUM_WIRE_FORMATS.md`). Exclude actions a task doesn't need, and turn
on prompt-injection detection when browsing untrusted pages.

**Example**: `cargo run --example computer_use`

## File Search

Semantic search over *file search stores* (resource names like
`fileSearchStores/my-store-123`), not over Files API uploads directly
(`import_file`, below, copies one into a store). Create a store, upload
documents into it, and wait for indexing before searching:

```rust,no_run
use genai_rs::{CreateFileSearchStoreRequest, FileUpload, PollOptions};

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let store = client
    .file_search_stores()
    .create(&CreateFileSearchStoreRequest::new().with_display_name("my-docs"))
    .await?;

// From disk (MIME type from the extension), or from memory with
// `FileUpload::from_bytes(data, mime_type)`
let document = client
    .file_search_stores()
    .upload(&store.name, FileUpload::from_path("handbook.pdf").with_display_name("handbook"))
    .await?;

// Required. A document still in STATE_PENDING is not an error — file search
// just returns no matches for it, so an upload-then-query sequence silently
// finds nothing without this. The default waits up to 60 s, polling every
// 500 ms.
client
    .file_search_stores()
    .documents()
    .wait_until_active(&document.name, PollOptions::new())
    .await?;
# Ok(())
# }
```

A document can carry custom metadata and its own chunking, and a file
already in the Files API can be imported instead of uploaded again. A store
can also pick its embedding model when it is created
(`CreateFileSearchStoreRequest::with_embedding_model("models/gemini-embedding-2")`;
unset, the API uses `models/gemini-embedding-001`):

```rust,no_run
use genai_rs::{ChunkingConfig, CustomMetadata, DocumentImport, DocumentUpload, FileUpload};

# async fn run(client: genai_rs::Client, store_name: &str) -> Result<(), genai_rs::GenaiError> {
// Metadata entries are strings, numbers or lists of strings, read back on
// `FileSearchDocument::custom_metadata` in the order sent. The chunk overlap
// must be smaller than the chunk, or the upload fails before any request.
let memo = client
    .file_search_stores()
    .upload(
        store_name,
        DocumentUpload::new(FileUpload::from_path("q4-memo.md"))
            .add_custom_metadata(CustomMetadata::string("team", "finance"))
            .add_custom_metadata(CustomMetadata::numeric("year", 2026.0))
            .add_custom_metadata(CustomMetadata::string_list("tags", ["budget", "q4"]))
            .with_chunking_config(ChunkingConfig::white_space(200, 20)),
    )
    .await?;

// Import a Files API upload: the document is a copy named after the file's
// ID, so deleting the file afterwards leaves it.
let file = client.files().upload(FileUpload::from_path("faq.md")).await?;
let faq = client
    .file_search_stores()
    .import_file(
        store_name,
        DocumentImport::new(&file.name).add_custom_metadata(CustomMetadata::string("source", "faq")),
    )
    .await?;
# let _ = (memo, faq);
# Ok(())
# }
```

`import_file` waits for the import operation (up to 60 s by default, set
with `DocumentImport::with_poll_options`). Don't retry one that times out:
the document already exists, pending, and a second import makes a second
copy. The error names the operation and the document to wait for instead.
Both uploaded and imported documents start pending, so wait for them as
above. Whether `with_metadata_filter` matches custom metadata has not been
verified live yet.

A store created in Google AI Studio works the same way; pass its resource
name. `client.file_search_stores().list()` and `.documents().list(store)` list
stores and documents (`.send()` for one page, `.items()` for all), and
`force_delete` removes a store or document with its contents.
`examples/file_search.rs` shows the full lifecycle, including cleanup.

```rust,no_run
use genai_rs::FileSearchConfig;

# async fn run(client: genai_rs::Client, store: genai_rs::FileSearchStore) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What does the report say about Q4 revenue?")
    .add_tool(FileSearchConfig::new(vec![store.name.clone()]))
    .create()
    .await?;

// The answer itself is the reliable output.
println!("{}", response.as_text().unwrap_or_default());
# Ok(())
# }
```

`FileSearchConfig` also takes `.with_top_k(n)` (maximum retrieved chunks) and
`.with_metadata_filter("category:technical")`.

> **The `file_search_result` step carries no chunks.** It has only `call_id`
> and `signature`, in the bindings, the spec and on the wire, streamed and
> stored (see File Search in [Enum Wire Formats](ENUM_WIRE_FORMATS.md#file-search)).
> Retrieved chunks are folded into the
> answer, which cites them with `file_citation` annotations
> (`all_annotations()`); `has_file_search_results()` says whether a search
> ran (#429).

## Retrieval

Ground responses in external retrieval backends: Vertex AI Search engines and
datastores, Vertex RAG Store corpora, or third-party search APIs (Exa.ai,
Parallel.ai). Configure via `RetrievalConfig`, which keeps the enabled
`retrieval_types` in sync with the per-backend configs.

> **Vertex-only.** The Gemini API rejects the `retrieval` tool as "allowed
> on the Gemini Enterprise Agent Platform"
> ([Enum Wire Formats](ENUM_WIRE_FORMATS.md#toolretrieval)), and
> the Gemini tool types are `google_maps`, `mcp_server`, `function`,
> `google_search`, `file_search`, `computer_use`, `code_execution` and
> `url_context`. The types below are modeled for spec parity and compile, but
> a request carrying them fails with a 400 on `generativelanguage.googleapis.com`.
> On the Gemini API, use [File Search](#file-search) for your own documents
> and [Google Search](#google-search) for the web.

### Vertex AI Search

```rust,no_run
use genai_rs::{Client, RetrievalConfig, VertexAiSearchConfig};

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
# let client = Client::new("api-key".to_string());
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("What does our handbook say about vacation policy?")
    .add_tool(RetrievalConfig::new().with_vertex_ai_search(
        VertexAiSearchConfig::new()
            .with_engine("projects/p/locations/global/engines/my-engine"),
    ))
    .create()
    .await?;
# Ok(())
# }
```

The other backends are configured the same way, through
`RetrievalConfig::with_*`:

| Backend | Config | Notes |
|---------|--------|-------|
| Vertex RAG Store | `RagStoreConfig::new(vec![RagResource::new(corpus)])`, `.with_rag_retrieval_config(RagRetrievalConfig::new().with_top_k(..).with_hybrid_search_alpha(..).with_filter(..).with_ranking(..))` | Hybrid search, filters, ranking |
| Exa.ai | `ExaAiSearchConfig::new(api_key)`, `.with_custom_config(json)` | The `api_key` is sent on the wire in the tool config |
| Parallel.ai | `ParallelAiSearchConfig::new()` (with its `api_key`) | As above |

Each `with_*` backend method also enables the matching `RetrievalType`.
Treat request logs as sensitive when a third-party key is configured.

## Google Maps

Grounds responses in place data.

```rust,no_run
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Find highly rated coffee shops near the Ferry Building in San Francisco")
    .with_google_maps()
    .create()
    .await?;

for result in response.google_maps_results() {
    for item in result.items {
        for place in item.places.iter().flatten() {
            println!("{}", place.name.as_deref().unwrap_or("<unnamed>"));
            if let Some(url) = &place.url {
                println!("  Maps URL: {}", url);
            }
        }
    }
}
# Ok(())
# }
```

`add_tool(GoogleMapsConfig::new().with_location(lat, lng).with_widget())`
biases results toward a location and requests a widget context token. Maps
grounding can also attach `Annotation::PlaceCitation` annotations (place id,
name, URL, review snippets) to the text.

**Example**: `cargo run --example google_maps`

## MCP Servers

The API calls tools on a remote MCP (Model Context Protocol) server for the
model.

```rust,no_run
use genai_rs::McpServerConfig;
use std::collections::HashMap;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let response = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("List the files in the project root")
    .add_tool(
        McpServerConfig::new("filesystem", "https://mcp.example.com/fs")
            // Restrict which tools the model may call
            .with_allowed_tools(vec!["read_file".to_string(), "list_dir".to_string()])
            .with_headers(HashMap::from([(
                "Authorization".to_string(),
                "Bearer token".to_string(),
            )])),
    )
    .create()
    .await?;
# let _ = response;
# Ok(())
# }
```

For a restriction with a mode, pass `AllowedTools` entries to
`with_allowed_tools_config()`:
`AllowedTools::new(vec!["read_file".into()]).with_mode(FunctionCallingMode::Auto)`.

**MCP calls arrive with their result in the same response.** The API runs
each MCP call server-side and returns an `mcp_server_tool_call` step (with
`server_name`) and its `mcp_server_tool_result`. Before that shape it
returned an answered `function_call` / `function_result` pair. Either way
the call is named `<server>:<tool>`, where `<server>` is the name you gave
`McpServerConfig` (for example `deepwiki:read_wiki_structure`); how the shape
changed, with dates, is under MCP identity in
[Enum Wire Formats](ENUM_WIRE_FORMATS.md#step). `response.mcp_calls()` reads
both back with the server, tool, arguments and result separated:

```rust,no_run
# fn show(response: &genai_rs::InteractionResponse) {
for call in response.mcp_calls() {
    println!("{}/{} -> {:?}", call.server, call.tool, call.result);
}
# }
```

In the `function_call` shape it counts a `<server>:<tool>` call only when
its result is in the same response, because a function you declare may
contain a colon too (the API accepts `weather:get`). The result is an
object holding the tool's text (`result`), the raw MCP `CallToolResult` as
a JSON string (`call_tool_result_json`), and `structured_content` on
success or `is_error: true` on failure. A failed call's step can still say
`is_error: false`, so read `call.is_error`, which checks both.
`response.function_calls()` includes MCP calls in the `function_call` shape,
and `pending_function_calls()` leaves them out, so the auto-function loops
don't try to run them. The oldest shape, a generic
`Step::ToolCall { id, signature, .. }` that names neither server nor tool,
is counted by `tool_calls()` and `step_summary().tool_call_count`, not by
`mcp_calls()` (#459).

An MCP interaction has ended in `RequiresAction` even after every call was
answered (a server bug, tracked in #473, not reproduced in the latest checks; see
[Server-side changes](INTERACTIONS_API_GAP.md#server-side-changes-live-2026-10-01)).
Treat `RequiresAction` with an empty `pending_function_calls()` and a text
answer as finished.

## Combining Tools

Tools can be combined in one request, with two exceptions (the live record
is under File Search in [Enum Wire Formats](ENUM_WIRE_FORMATS.md#file-search)):

| Combination | Result |
|-------------|--------|
| `file_search` + `google_search` | **400**: "`'google_search'` and `'file_search'` cannot be combined in the same request. Please choose one to continue." |
| `file_search` + `url_context` | **400**, the same message naming `url_context` |
| `file_search` + `code_execution` | Accepted |

To ground on both internal documents and the web, run two interactions and
combine the results.

Built-in tools also combine with your own functions. With
`create_with_auto_functions()`, add your `#[tool]` declarations explicitly,
because setting any tool switches off registry discovery (see
[Function Calling](FUNCTION_CALLING.md#automatic-execution-create_with_auto_functions)):

```rust,no_run
# use genai_rs_macros::tool;
# /// Returns the user's stored preferences.
# #[tool]
# fn get_user_prefs() -> String { String::new() }
# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
// get_user_prefs is a #[tool] function
let result = client
    .interaction()
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_text("Personalize search results based on my preferences")
    .with_google_search()
    .add_function(get_user_prefs_declaration())
    .create_with_auto_functions()
    .await?;
# let _ = result;
# Ok(())
# }
```

## Response Helpers Reference

| Method | Tool | Returns |
|--------|------|---------|
| `has_google_search_calls()` | Google Search | `bool` |
| `google_search_calls()` | Google Search | `Vec<&str>` (queries) |
| `has_google_search_results()` | Google Search | `bool` |
| `google_search_results()` | Google Search | `Vec<&GoogleSearchResultItem>` |
| `has_code_execution_calls()` | Code Execution | `bool` |
| `code_execution_calls()` | Code Execution | `Vec<CodeExecutionCallInfo>` |
| `has_code_execution_results()` | Code Execution | `bool` |
| `code_execution_results()` | Code Execution | `Vec<CodeExecutionResultInfo>` |
| `successful_code_output()` | Code Execution | `Option<&CodeExecutionOutput>` |
| `has_url_context_calls()` | URL Context | `bool` |
| `url_context_call_urls()` | URL Context | `Vec<&str>` |
| `has_url_context_results()` | URL Context | `bool` |
| `url_context_results()` | URL Context | `Vec<UrlContextResultInfo>` |
| `has_file_search_results()` | File Search | `bool` (whether a search ran; its step carries no chunks) |
| `has_google_maps_results()` | Google Maps | `bool` |
| `google_maps_results()` | Google Maps | `Vec<GoogleMapsResultInfo>` |
| `function_calls()` | MCP (`<server>:<tool>`) and your functions | `Vec<FunctionCallInfo>` |
| `mcp_calls()` | MCP, with server and tool split out | `Vec<McpCallInfo>` |
| `has_tool_calls()` | Generic server-side tools (the oldest MCP shape) | `bool` |
| `tool_calls()` | Generic server-side tools (the oldest MCP shape) | `Vec<ToolCallInfo>` |
| `has_annotations()` | Any grounded | `bool` |
| `all_annotations()` | Any grounded | `Vec<&Annotation>` |
| `step_summary()` | All | `StepSummary` (per-step-type counts) |

## Examples

| Example | Tools Demonstrated |
|---------|-------------------|
| `google_search` | Google Search with streaming |
| `code_execution` | Python execution and result handling |
| `url_context` | URL fetching |
| `computer_use` | Browser automation |
| `file_search` | Document search over file search stores |
| `google_maps` | Place grounding |
