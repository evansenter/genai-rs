# Troubleshooting

Symptoms and fixes, each with a link to the guide that covers it.

## First: look at the wire

```bash
LOUD_WIRE=1 cargo run --example simple_interaction            # requests, responses, SSE frames
```

For library logs, run your program with `RUST_LOG=genai_rs=debug` after
installing a `tracing` subscriber; the examples install none.

`LOUD_WIRE` is read once, when the `Client` is built, so set it before your
program starts. Error responses are printed in full. For output format,
`RUST_LOG=genai_rs::wire=debug` and programmatic capture, see
[Logging Strategy](docs/LOGGING_STRATEGY.md).

Every request sends `Api-Revision: 2026-05-20`, except the second request of
a resumable upload, which goes to the session URL the first one returned and
carries neither the key nor the header. The server currently ignores the
header and serves the 2026-05-20 protocol whatever value it carries, so
changing it changes nothing.

## Errors

| Symptom | Fix |
|---------|-----|
| `Api { status_code: 401 \| 403, .. }` | `GEMINI_API_KEY` is unset, invalid, or lacks access to the feature |
| `Api { status_code: 404, .. }` naming a model or agent | Use `genai_rs::DEFAULT_MODEL` (or another constant in the crate root) instead of a typed id |
| `Api { status_code: 429, .. }` | Rate limited. Retry with backoff and honor `error.retry_after()`; see [Reliability](docs/RELIABILITY.md) |
| `Api { status_code: 400, .. }` | The `message` usually names the field. Some fields are Vertex-only and rejected by the Gemini API (see [docs/INTERACTIONS_API_GAP.md](docs/INTERACTIONS_API_GAP.md)) |
| A 400 that passes on re-run | See [Known transient errors](docs/ERROR_HANDLING.md#known-transient-errors) |
| `GenaiError::Timeout(_)` | The request-level `with_timeout()` elapsed |
| `GenaiError::Http(e)` with `e.is_timeout()` | A **client-level** timeout elapsed before the response headers: the 30 s default connect timeout (`e.is_connect()` too; change it with `with_connect_timeout()`), `ClientBuilder::with_timeout()` (caps every request; a request-level timeout cannot extend it) or `with_read_timeout()`; see [Timeouts](docs/RELIABILITY.md#timeouts) |
| A connect timeout "after 30 s" in a `start_paused = true` test against a local server | Tokio's paused clock auto-advanced to the connect timer while the connect was in flight. Build the test client with `with_connect_timeout(Duration::MAX)`; see [Tests on a paused clock](docs/RELIABILITY.md#tests-on-a-paused-clock) |
| `GenaiError::StreamInterrupted { .. }` | A stream was cut off before its terminal event: the server closed early, or the transport failed mid-body (a reset, or a client-level timeout between chunks, kept as `source`). From `create_stream_with_auto_functions()`, also a round that ended on an event this crate doesn't recognize. Retryable; see [Cut-off streams](docs/RELIABILITY.md#cut-off-streams) |
| `GenaiError::InvalidInput(_)` before any request is sent | The builder rejected the combination (for example, no input, both model and agent, or `with_store_disabled()` with chaining or background) |
| `Thinking level THINKING_LEVEL_MINIMAL is not supported for this model` | The model you passed to `with_model()` does not take `ThinkingLevel::Minimal`. Use `Low`, or a model that takes it, as `DEFAULT_MODEL` does |
| TLS errors in minimal containers | The crate verifies against the OS trust store; install a CA bundle |

## Function calling

**The model answers in text instead of calling your function.**
- Check that the request has a `tools` array (`LOUD_WIRE=1`).
- `create_with_auto_functions()` always declares `ToolService` functions,
  but it declares registered `#[tool]` functions only when no tools are set on
  the request. Once you set any tool (`add_function()`,
  `with_google_search()`, ...), add the `#[tool]` declarations you want too.
- Tools are not inherited across turns: resend them on every new user turn
  that should be able to call them.
- To force a call, use `.with_function_calling_mode(FunctionCallingMode::Any)`.

**Wrong or missing arguments.** Improve the parameter descriptions. For
constrained values, declare a JSON-schema `enum` with
`FunctionDeclaration::builder(..).add_parameter(..)`. Missing or mistyped
arguments reach the model as `{"error": "Argument mismatch: ..."}`; see
[Function calling errors](docs/ERROR_HANDLING.md#function-calling-errors).

**The model sees your JSON as a string.** A `#[tool]` returning a `String`
is sent as `{"result": "<the string>"}`. Return a `serde_json::Value` or a
`Serialize` struct instead; see
[What a `#[tool]` function's return value becomes](docs/ERROR_HANDLING.md#what-a-tool-functions-return-value-becomes).

**The loop stops early.** The auto-function loop allows 5 rounds by default.
When it hits the limit it returns a partial `AutoFunctionResult` with
`reached_max_loops: true`. Raise the limit with
`.with_max_function_call_loops(n)`.

**`create_with_auto_functions()` errors immediately with store disabled.**
The loop chains turns by `previous_interaction_id`, so it needs storage.
Stateless conversations need the manual loop; see
[Function Calling](docs/FUNCTION_CALLING.md#manual-function-handling).

## Streaming

**The stream ends early.**
- `Err(GenaiError)` items are transport, parse or timeout errors. A
  cut-off body is `GenaiError::StreamInterrupted`.
- A `StreamChunk::Error { message, code, .. }` event is a server-side error; it
  is terminal.
- A client-level total timeout (`ClientBuilder::with_timeout`) cuts off long
  streams. Prefer `with_read_timeout`, which bounds each gap and also
  reaches `interactions().stream()`, or the request-level timeout, which
  applies between chunks of `create_stream()`.
- Only background interactions can resume from the last `event_id`; a
  dropped foreground stream is cancelled server-side. See
  [Stream Resume](docs/STREAMING_API.md#stream-resume).

## Multimodal and files

| Symptom | Fix |
|---------|-----|
| The model says it can't see the image | Use full MIME types (`"image/png"`, not `"png"`) and standard base64 |
| Inline video fails with a generic `400 Request contains an invalid argument` | The clip is shorter than one sampled frame (sub-second at the default ~1 fps). Use a longer clip or raise `fps`; see [Multimodal](docs/MULTIMODAL.md#video-processing) |
| An uploaded file is not usable yet | `client.files().wait_until_active(&file.name, PollOptions::new()).await?` returns the ready `FileMetadata` (by default it polls every 2 s for up to 2 min; `PollOptions` changes both); `client.files().get(&file.name)` and `is_active()` / `is_processing()` / `is_failed()` show the state |
| Image generation returns text | Use `genai_rs::DEFAULT_IMAGE_MODEL` and `.with_image_output()` |
| File Search finds nothing right after an upload | Wait with `client.file_search_stores().documents().wait_until_active(&doc.name, PollOptions::new())` (by default up to 60 s, polling every 500 ms); a pending document just returns no matches |
| No retrieved chunks in the File Search step | Expected: the `file_search_result` step carries only `call_id` and `signature` (see [File Search](docs/ENUM_WIRE_FORMATS.md#file-search)). The chunks are folded into the answer, cited by `file_citation` annotations (`all_annotations()`); `has_file_search_results()` says whether a search ran (#429) |
| `'google_search' and 'file_search' cannot be combined` | File Search can't be combined with Google Search or URL Context in one request |

## Other questions

**"Unknown ... type" warnings in the logs.** The API returned a value the
crate doesn't model yet. It is preserved in an `Unknown` variant and your code
keeps working (the [Evergreen](https://github.com/google-deepmind/evergreen-spec)
pattern). Match with a wildcard arm and consider upgrading.

**Can I use this synchronously?** No. The crate is async-only (Tokio).

**Why do tests fail intermittently?** LLM output varies. Assert on
structure, use semantic validation for text, and see
[docs/TESTING.md](docs/TESTING.md).

## Reporting an issue

Include the `LOUD_WIRE=1` output (secrets are redacted), `rustc --version`,
the `genai-rs` version, and the `request_id` from any `GenaiError::Api`.
Open issues at <https://github.com/evansenter/genai-rs/issues>.
