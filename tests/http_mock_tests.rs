//! Offline tests against a local HTTP stub, via `ClientBuilder::with_base_url`.
//!
//! These cover client behavior that only shows on the wire — request shapes,
//! error mapping, SSE framing, and the auto-function loop — without an API
//! key. The stub lives in `common/http_stub.rs`, shared with
//! `http_mock_resources.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "a test reports a failure by panicking"
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::http_stub::{Recorded, Reply, Stub, hold_clock};
use futures_util::StreamExt;
use genai_rs::{
    AutoFunctionStreamChunk, AutoFunctionStreamEvent, CallableFunction, Client, FileUpload,
    FunctionDeclaration, FunctionError, FunctionFuture, GenaiError, PollOptions, StreamChunk,
    StreamEvent, ToolService,
};
use serde_json::{Value, json};

// =============================================================================
// Fixtures
// =============================================================================

fn function_call_response(id: &str, call_id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "status": "requires_action",
        "steps": [{"type": "function_call", "id": call_id, "name": name, "arguments": {}}]
    })
}

fn text_response(id: &str, text: &str) -> Value {
    json!({
        "id": id,
        "status": "completed",
        "steps": [{"type": "model_output", "content": [{"type": "text", "text": text}]}]
    })
}

fn declared_function_names(request: &Recorded) -> Vec<String> {
    request.json()["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter(|t| t["type"] == "function")
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// A `#[tool]` in this binary's global registry, shadowed by the service
/// function of the same name below.
#[genai_rs_macros::tool]
fn mock_shared_tool() -> String {
    "from registry".to_string()
}

/// A service-provided function returning a fixed marker.
struct ServiceTool {
    name: &'static str,
}

impl CallableFunction for ServiceTool {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder(self.name)
            .with_description("service-provided test function")
            .build()
    }

    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async move { Ok(json!({"source": "service"})) })
    }
}

struct Service(Vec<&'static str>);

impl ToolService for Service {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        self.0
            .iter()
            .map(|&name| Arc::new(ServiceTool { name }) as Arc<dyn CallableFunction>)
            .collect()
    }
}

// =============================================================================
// Request shape and base URL
// =============================================================================

#[tokio::test]
async fn base_url_prefix_and_standard_headers_are_used() {
    let stub = Stub::replying(vec![Reply::json(200, text_response("int-1", "hi"))]).await;
    let client = Client::builder("test-key".to_string())
        .with_base_url(format!("{}/proxy/", stub.base_url))
        .build()
        .unwrap();

    let response = client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .create()
        .await
        .unwrap();
    assert_eq!(response.as_text(), Some("hi"));

    let [request] = stub.requests().try_into().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/proxy/v1beta/interactions");
    assert_eq!(request.header("x-goog-api-key"), Some("test-key"));
    assert_eq!(request.header("api-revision"), Some("2026-05-20"));
    assert!(request.json().get("stream").is_none());
}

/// `with_api_version` replaces the `v1beta` segment of every URL, the
/// upload one included.
#[tokio::test]
async fn api_version_replaces_the_path_segment() {
    let stub = Stub::replying(vec![
        Reply::json(200, text_response("int-1", "hi")),
        Reply::json(200, text_response("int-1", "hi")),
        Reply::json(200, json!({})).header("x-goog-upload-url", "{base}/upload-session/1"),
        Reply::json(
            200,
            json!({"file": {"name": "files/abc", "mimeType": "text/plain", "uri": "https://x/files/abc", "state": "ACTIVE"}}),
        ),
    ])
    .await;
    let client = Client::builder("test-key".to_string())
        .with_base_url(&stub.base_url)
        .with_api_version("v1")
        .build()
        .unwrap();

    client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .create()
        .await
        .unwrap();
    client.interactions().get("int-1").await.unwrap();
    client
        .files()
        .upload(FileUpload::from_bytes(b"hello".to_vec(), "text/plain"))
        .await
        .unwrap();

    let targets: Vec<String> = stub.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(
        targets,
        [
            "/v1/interactions",
            "/v1/interactions/int-1",
            "/upload/v1/files",
            "/upload-session/1"
        ]
    );
}

#[tokio::test]
async fn execute_clears_a_stream_flag_set_by_hand() {
    let stub = Stub::replying(vec![Reply::json(200, text_response("int-1", "hi"))]).await;
    let client = stub.client();
    let mut request = client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .build()
        .unwrap();
    request.stream = Some(true);

    client.execute(request).await.unwrap();
    assert!(stub.requests()[0].json().get("stream").is_none());
}

#[tokio::test]
async fn execute_stream_sends_stream_true() {
    let stub = Stub::replying(vec![Reply::sse(&[
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"completed\"}}\n\n",
    ])])
    .await;
    let client = stub.client();
    // Built without touching `stream`, the way `execute_stream`'s own docs do.
    let request = client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .build()
        .unwrap();

    let events: Vec<_> = client.execute_stream(request).collect().await;
    assert!(matches!(
        events.as_slice(),
        [Ok(event)] if matches!(event.chunk, StreamChunk::Completed { .. })
    ));

    let [request] = stub.requests().try_into().unwrap();
    assert_eq!(request.target, "/v1beta/interactions?alt=sse");
    assert_eq!(request.json()["stream"], json!(true));
}

/// The create streams own a clone of the client, like `interactions().stream()`
/// (D-017), so a task can drive one after the client and the builder are
/// gone (#498).
#[tokio::test]
async fn create_stream_can_be_spawned() {
    let completed = "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"completed\"}}\n\n";
    let stub = Stub::replying(vec![
        Reply::sse(&[completed]),
        Reply::sse(&[completed]),
        Reply::sse(&[completed]),
    ])
    .await;

    let (create, execute, auto) = {
        let client = stub.client();
        let request = client
            .interaction()
            .with_model("test-model")
            .with_text("Hi")
            .build()
            .unwrap();
        (
            client
                .interaction()
                .with_model("test-model")
                .with_text("Hi")
                .create_stream(),
            client.execute_stream(request),
            client
                .interaction()
                .with_model("test-model")
                .with_text("Hi")
                .create_stream_with_auto_functions(),
        )
        // `client` is dropped here.
    };

    let create = tokio::spawn(create.collect::<Vec<_>>()).await.unwrap();
    assert!(
        matches!(create.as_slice(), [Ok(e)] if matches!(e.chunk, StreamChunk::Completed { .. })),
        "{create:?}"
    );
    let execute = tokio::spawn(execute.collect::<Vec<_>>()).await.unwrap();
    assert!(
        matches!(execute.as_slice(), [Ok(e)] if matches!(e.chunk, StreamChunk::Completed { .. })),
        "{execute:?}"
    );
    let auto = tokio::spawn(auto.collect::<Vec<_>>()).await.unwrap();
    assert!(
        matches!(auto.as_slice(), [Ok(e)] if matches!(e.chunk, AutoFunctionStreamChunk::Complete { .. })),
        "{auto:?}"
    );
    assert_eq!(stub.requests().len(), 3);
}

/// `stream` belongs to the transport. `extra` is written after the modeled
/// fields and the API keeps the last of a repeated key, so a copy there
/// would win: an SSE answer to `create()`. Both send paths drop it.
#[tokio::test]
async fn a_stream_key_in_extra_is_dropped_on_both_send_paths() {
    let stub = Stub::replying(vec![
        Reply::json(200, text_response("int-1", "hi")),
        Reply::sse(&[
            "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-2\",\"status\":\"completed\"}}\n\n",
        ]),
    ])
    .await;
    let client = stub.client();

    let response = client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .add_extra("stream", json!(true))
        .create()
        .await
        .unwrap();
    assert_eq!(response.as_text(), Some("hi"));

    let events: Vec<_> = client
        .interaction()
        .with_model("test-model")
        .with_text("Hello")
        .add_extra("stream", json!(false))
        .add_extra("brand_new_field", json!(1))
        .create_stream()
        .collect()
        .await;
    assert!(
        matches!(events.as_slice(), [Ok(event)] if event.is_complete()),
        "{events:?}"
    );

    let [plain, streamed] = stub.requests().try_into().unwrap();
    // The raw bodies: a parsed one keeps only the last of a repeated key.
    let raw = |request: &Recorded| String::from_utf8(request.body.clone()).unwrap();
    assert!(!raw(&plain).contains(r#""stream""#), "{}", raw(&plain));
    assert_eq!(
        raw(&streamed).matches(r#""stream""#).count(),
        1,
        "{}",
        raw(&streamed)
    );
    assert_eq!(streamed.json()["stream"], json!(true));
    // Other extra keys are still sent.
    assert_eq!(streamed.json()["brand_new_field"], json!(1));
}

#[tokio::test]
async fn interactions_resume_stream_asks_for_sse_and_resumes() {
    let stub = Stub::replying(vec![Reply::sse(&[
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"b\"},\"event_id\":\"evt-4\"}\n\n",
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"completed\"}}\n\n",
    ])])
    .await;
    let client = stub.client();

    let events: Vec<_> = client
        .interactions()
        .resume_stream("int-1", "evt-3")
        .collect()
        .await;
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0].as_ref().unwrap().event_id.as_deref(),
        Some("evt-4")
    );

    let [request] = stub.requests().try_into().unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.target,
        "/v1beta/interactions/int-1?alt=sse&stream=true&last_event_id=evt-3"
    );
}

// =============================================================================
// SSE framing, end to end
// =============================================================================

async fn stream_events(chunks: &[&str]) -> Vec<Result<StreamEvent, GenaiError>> {
    let stub = Stub::replying(vec![Reply::sse(chunks)]).await;
    let client = stub.client();
    let request = client
        .interaction()
        .with_model("test-model")
        .with_text("Hi")
        .build()
        .unwrap();
    client.execute_stream(request).collect().await
}

/// The stream's items as text. These framing fixtures mostly stop without a
/// terminal event, so the cut-off error that then ends the stream is dropped
/// (`stream_without_a_terminal_event_ends_in_an_error` covers it).
async fn stream_texts(chunks: &[&str]) -> Vec<String> {
    stream_events(chunks)
        .await
        .into_iter()
        .filter_map(|event| match event {
            Err(GenaiError::StreamInterrupted { source: None, .. }) => None,
            Err(e) => panic!("stream error: {e:?}"),
            Ok(event) => Some(match event.chunk {
                StreamChunk::StepDelta { delta, .. } => {
                    delta.as_text().unwrap_or_default().to_string()
                }
                StreamChunk::Completed {
                    interaction: response,
                    ..
                } => format!("<completed {}>", response.all_text()),
                other => format!("<{other:?}>"),
            }),
        })
        .collect()
}

#[tokio::test]
async fn stream_without_a_terminal_event_ends_in_an_error() {
    let events = stream_events(&[&format!("data: {}\n\n", delta_event("a"))]).await;
    let [Ok(_), Err(err)] = events.as_slice() else {
        panic!("expected a delta, then the cut-off error: {events:?}");
    };
    assert!(
        matches!(err, GenaiError::StreamInterrupted { message, source: None }
            if message.contains("before interaction.completed")),
        "{err:?}"
    );
    assert!(err.is_retryable(), "a cut-off stream is transient");
}

/// A stream that ends on an event the crate doesn't recognize may have
/// ended on a new terminal event, so it ends cleanly (Evergreen).
#[tokio::test]
async fn stream_ending_on_an_unknown_event_is_not_cut_off() {
    let events = stream_events(&[
        &format!("data: {}\n\n", delta_event("a")),
        "data: {\"event_type\":\"interaction.archived\"}\n\n",
    ])
    .await;
    assert!(
        matches!(
            events.as_slice(),
            [Ok(_), Ok(StreamEvent { chunk: StreamChunk::Unknown { chunk_type, .. }, .. })]
                if chunk_type == "interaction.archived"
        ),
        "{events:?}"
    );
}

/// A bare JSON line right after an unterminated `data:` event still parses
/// as its own error event, rather than joining the pending payload.
#[tokio::test]
async fn bare_json_error_line_ends_a_pending_event() {
    let events = stream_events(&[&format!(
        "data: {}\n{{\"error\":{{\"message\":\"blocked\",\"code\":\"recitation\"}}}}\n",
        delta_event("x")
    )])
    .await;
    assert!(
        matches!(
            events.as_slice(),
            [Ok(_), Ok(StreamEvent { chunk: StreamChunk::Error { code: Some(code), .. }, .. })]
                if code == "recitation"
        ),
        "{events:?}"
    );
}

/// The API's mid-stream error: a bare JSON line, no `data:` prefix and no
/// blank line, then EOF (live 2026-11-01, a recitation block).
#[tokio::test]
async fn bare_json_error_line_is_a_stream_error_event() {
    let events = stream_events(&[
        &format!("data: {}\n\n", delta_event("one, two")),
        "{\"error\":{\"message\":\"Request blocked due to copyright/recitation content. Please modify your input and retry.\",\"code\":\"recitation\"}}\n",
    ])
    .await;
    let [Ok(_), Ok(last)] = events.as_slice() else {
        panic!("expected a delta then the error, got {events:?}");
    };
    match &last.chunk {
        StreamChunk::Error { message, code, .. } => {
            assert!(message.starts_with("Request blocked"), "{message}");
            assert_eq!(code.as_deref(), Some("recitation"));
        }
        other => panic!("expected StreamChunk::Error, got {other:?}"),
    }
}

fn delta_event(text: &str) -> String {
    format!(
        "{{\"event_type\":\"step.delta\",\"index\":0,\"delta\":{{\"type\":\"text\",\"text\":\"{text}\"}}}}"
    )
}

#[tokio::test]
async fn sse_final_event_without_trailing_newline_is_delivered() {
    let first = format!("data: {}\n\n", delta_event("a"));
    let last = format!("data: {}", delta_event("b"));
    assert_eq!(stream_texts(&[&first, &last]).await, ["a", "b"]);
}

#[tokio::test]
async fn sse_multi_line_data_is_one_event() {
    let chunk = "data: {\"event_type\":\"step.delta\",\"index\":0,\ndata: \"delta\":{\"type\":\"text\",\"text\":\"joined\"}}\n\n";
    assert_eq!(stream_texts(&[chunk]).await, ["joined"]);
}

#[tokio::test]
async fn sse_event_split_across_reads_and_crlf_framing() {
    let event = format!("event: step.delta\r\ndata: {}\r\n\r\n", delta_event("x"));
    let (head, tail) = event.split_at(event.len() / 2);
    assert_eq!(stream_texts(&[head, tail]).await, ["x"]);
}

#[tokio::test]
async fn sse_comments_ids_and_done_marker_are_ignored() {
    let chunk = format!(
        ": keep-alive\n\nid: 1\nretry: 100\ndata: {}\n\ndata: [DONE]\n\n",
        delta_event("y")
    );
    assert_eq!(stream_texts(&[&chunk]).await, ["y"]);
}

#[tokio::test]
async fn sse_step_accumulation_fills_the_completed_response() {
    let chunks = [
        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"model_output\",\"content\":[]}}\n\n".to_string(),
        format!("data: {}\n\n", delta_event("Hel")),
        format!("data: {}\n\n", delta_event("lo")),
        "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n".to_string(),
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"i\",\"status\":\"completed\"}}\n\n".to_string(),
    ];
    let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let texts = stream_texts(&chunks).await;
    assert_eq!(texts.last().map(String::as_str), Some("<completed Hello>"));
}

/// The `Completed` response the accumulator assembles from a stream.
async fn completed_from(chunks: &[String]) -> genai_rs::InteractionResponse {
    let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
    *stream_events(&chunks)
        .await
        .into_iter()
        .find_map(|event| match event.expect("stream event").chunk {
            StreamChunk::Completed {
                interaction: response,
                ..
            } => Some(response),
            _ => None,
        })
        .expect("a completed response")
}

/// The multi-image stream as it came live (2026-11-04,
/// `gemini-3.1-flash-image`, asked for an illustrated two-step guide): a
/// text-only `model_output`, then for each image a `thought` step carrying
/// only a signature delta and a `model_output` step whose first delta is the
/// whole image (naming its mime_type) and whose next is text. One image per
/// step, and an `interaction.completed` without `steps`, so the accumulator
/// is the only source of the final steps.
#[tokio::test]
async fn sse_images_in_separate_steps_as_streamed_live() {
    let event = |value: Value| format!("data: {value}\n\n");
    let mut chunks = vec![
        event(
            json!({"event_type": "interaction.created", "interaction": {"id": "i", "object": "interaction"}}),
        ),
        event(json!({"event_type": "step.start", "index": 0, "step": {"type": "model_output"}})),
        event(
            json!({"event_type": "step.delta", "index": 0, "delta": {"type": "text", "text": "Two steps."}}),
        ),
        event(json!({"event_type": "step.stop", "index": 0})),
    ];
    for (index, data) in [
        (1, "/9j/4AAQSkZJRgABAQAAAQ=="),
        (3, "/9j/4AAQSkZJRgABAgAAAQ=="),
    ] {
        chunks.extend([
            event(json!({"event_type": "step.start", "index": index, "step": {"type": "thought"}})),
            event(json!({"event_type": "step.delta", "index": index,
                         "delta": {"type": "thought_signature", "signature": "sig"}})),
            event(json!({"event_type": "step.stop", "index": index})),
            event(json!({"event_type": "step.start", "index": index + 1,
                         "step": {"type": "model_output"}})),
            event(json!({"event_type": "step.delta", "index": index + 1,
                         "delta": {"type": "image", "mime_type": "image/jpeg", "data": data}})),
            event(json!({"event_type": "step.delta", "index": index + 1,
                         "delta": {"type": "text", "text": "\n***"}})),
            event(json!({"event_type": "step.stop", "index": index + 1})),
        ]);
    }
    chunks.push(
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"i\",\"status\":\"completed\"}}\n\ndata: [DONE]\n\n".to_string(),
    );
    let response = completed_from(&chunks).await;

    let kinds: Vec<&str> = response
        .steps
        .iter()
        .map(genai_rs::Step::step_type)
        .collect();
    assert_eq!(
        kinds,
        [
            "model_output",
            "thought",
            "model_output",
            "thought",
            "model_output"
        ]
    );
    for step in [&response.steps[2], &response.steps[4]] {
        let content = step.content().expect("a content step");
        assert_eq!(content.len(), 2, "one image, then its text: {content:?}");
        assert!(content[0].is_image() && content[1].as_text() == Some("\n***"));
    }
    let images: Vec<Vec<u8>> = response
        .images()
        .into_iter()
        .map(|image| image.bytes().expect("each image decodes"))
        .collect();
    assert_eq!(images.len(), 2);
    assert_ne!(images[0], images[1]);
}

/// Two images in one `model_output` step must stay two blocks (#491);
/// merged by kind, they were one corrupt base64 string. This shape is
/// defensive: no live stream has shown it (three `gemini-3.1-flash-image`
/// probes on 2026-11-04 put each image in its own step, as in
/// `sse_images_in_separate_steps_as_streamed_live`). It keeps their delta
/// shape, each image whole in one delta naming its mime_type, and the
/// `interaction.completed` without `steps`.
#[tokio::test]
async fn sse_two_images_in_one_step_stay_two_blocks() {
    let image = |data: &str| {
        format!(
            "data: {}\n\n",
            json!({"event_type": "step.delta", "index": 0,
                   "delta": {"mime_type": "image/jpeg", "data": data, "type": "image"}})
        )
    };
    let chunks = [
        "data: {\"event_type\":\"interaction.created\",\"interaction\":{\"id\":\"i\",\"object\":\"interaction\"}}\n\n".to_string(),
        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"model_output\"}}\n\n".to_string(),
        image("/9j/4AAQSkZJRgABAQAAAQ=="),
        image("/9j/4AAQSkZJRgABAgAAAQ=="),
        format!("data: {}\n\n", delta_event("Two steps.")),
        "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n".to_string(),
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"i\",\"status\":\"completed\"}}\n\ndata: [DONE]\n\n".to_string(),
    ];
    let response = completed_from(&chunks).await;

    // Each block decodes on its own; the merged string, with `==` padding
    // mid-way, did not.
    let images: Vec<Vec<u8>> = response
        .images()
        .into_iter()
        .map(|image| image.bytes().expect("each image decodes"))
        .collect();
    assert_eq!(images.len(), 2, "two images, two blocks");
    assert_eq!(images[0][..4], [0xFF, 0xD8, 0xFF, 0xE0], "a JPEG header");
    assert_ne!(images[0], images[1]);
    assert_eq!(response.as_text(), Some("Two steps."));
}

// =============================================================================
// Error mapping
// =============================================================================

#[tokio::test]
async fn api_error_carries_request_id_retry_after_and_envelope_message() {
    let stub = Stub::replying(vec![
        Reply::json(
            429,
            json!({"error": {"message": "Quota exceeded for this project.", "code": "resource_exhausted"}}),
        )
        .header("x-goog-request-id", "req-42")
        .header("retry-after", "7"),
    ])
    .await;

    let err = stub.client().interactions().get("int-1").await.unwrap_err();
    match &err {
        GenaiError::Api {
            status_code,
            message,
            request_id,
            retry_after,
        } => {
            assert_eq!(*status_code, 429);
            assert_eq!(
                message,
                "resource_exhausted: Quota exceeded for this project."
            );
            assert_eq!(request_id.as_deref(), Some("req-42"));
            assert_eq!(*retry_after, Some(Duration::from_secs(7)));
        }
        other => panic!("expected Api error, got {other:?}"),
    }
    assert!(err.is_retryable());
    assert_eq!(err.retry_after(), Some(Duration::from_secs(7)));
}

#[tokio::test]
async fn api_error_standard_envelope_and_raw_bodies() {
    let long_message = "x".repeat(400);
    let stub = Stub::replying(vec![
        Reply::json(
            400,
            json!({"error": {"code": 400, "message": long_message, "status": "INVALID_ARGUMENT"}}),
        ),
        Reply::text(502, "<html>Bad Gateway</html>"),
    ])
    .await;
    let client = stub.client();

    let err = client.interactions().get("int-1").await.unwrap_err();
    assert!(
        matches!(&err, GenaiError::Api { status_code: 400, message, .. }
            if *message == format!("INVALID_ARGUMENT: {long_message}")),
        "long envelope messages must not be truncated: {err:?}"
    );
    assert!(!err.is_retryable());

    let err = client.interactions().get("int-1").await.unwrap_err();
    assert!(
        matches!(&err, GenaiError::Api { status_code: 502, message, .. }
            if message == "<html>Bad Gateway</html>"),
        "{err:?}"
    );
    assert!(err.is_retryable());
}

#[tokio::test]
async fn unparseable_success_body_is_malformed_response() {
    let stub = Stub::replying(vec![
        Reply::json(200, json!({"id": 42})),
        Reply::text(200, "<html>captive portal</html>"),
    ])
    .await;
    let client = stub.client();
    let err = client.interactions().get("int-1").await.unwrap_err();
    assert!(matches!(err, GenaiError::MalformedResponse(_)), "{err:?}");
    let err = client.interactions().get("int-1").await.unwrap_err();
    assert!(matches!(err, GenaiError::MalformedResponse(_)), "{err:?}");
    assert!(!err.is_retryable());
}

// =============================================================================
// Files
// =============================================================================

#[tokio::test]
async fn file_upload_uses_the_base_url_for_both_legs() {
    let stub = Stub::replying(vec![
        Reply::json(200, json!({})).header("x-goog-upload-url", "{base}/upload-session/1"),
        Reply::json(
            200,
            json!({"file": {"name": "files/abc", "mimeType": "text/plain", "uri": "https://x/files/abc", "state": "ACTIVE"}}),
        ),
    ])
    .await;

    let file = stub
        .client()
        .files()
        .upload(
            FileUpload::from_bytes(b"hello".to_vec(), "text/plain")
                .with_display_name("greeting.txt"),
        )
        .await
        .unwrap();
    assert_eq!(file.name, "files/abc");

    let [start, finish] = stub.requests().try_into().unwrap();
    assert_eq!(start.target, "/upload/v1beta/files");
    assert_eq!(start.header("x-goog-upload-command"), Some("start"));
    assert_eq!(start.json()["file"]["displayName"], "greeting.txt");
    assert_eq!(finish.target, "/upload-session/1");
    assert_eq!(
        finish.header("x-goog-upload-command"),
        Some("upload, finalize")
    );
    assert_eq!(finish.body, b"hello");
}

#[tokio::test]
async fn file_upload_without_session_url_is_malformed_response() {
    let stub = Stub::replying(vec![Reply::json(200, json!({}))]).await;
    let err = stub
        .client()
        .files()
        .upload(FileUpload::from_bytes(b"hello".to_vec(), "text/plain"))
        .await
        .unwrap_err();
    assert!(matches!(err, GenaiError::MalformedResponse(_)), "{err:?}");
}

#[tokio::test]
async fn wait_until_active_polls_then_returns_active() {
    let file = |state: &str| json!({"name": "files/abc", "mimeType": "video/mp4", "uri": "u", "state": state});
    let stub = Stub::replying(vec![
        Reply::json(200, file("PROCESSING")),
        Reply::json(200, file("ACTIVE")),
    ])
    .await;
    let client = stub.client();
    let poll = PollOptions::new()
        .with_poll_interval(Duration::from_millis(10))
        .with_timeout(Duration::from_secs(5));

    let ready = client
        .files()
        .wait_until_active("files/abc", poll)
        .await
        .unwrap();
    assert!(ready.is_active());
    let targets: Vec<_> = stub.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(targets, ["/v1beta/files/abc", "/v1beta/files/abc"]);
}

#[tokio::test]
async fn wait_until_active_failure_is_terminal_not_retryable() {
    let failed = json!({
        "name": "files/abc", "mimeType": "video/mp4", "uri": "u", "state": "FAILED",
        "error": {"code": 13, "message": "transcoding failed"}
    });
    let stub = Stub::replying(vec![Reply::json(200, failed)]).await;
    let poll = PollOptions::new()
        .with_poll_interval(Duration::from_millis(10))
        .with_timeout(Duration::from_secs(5));

    let err = stub
        .client()
        .files()
        .wait_until_active("files/abc", poll)
        .await
        .unwrap_err();
    assert!(matches!(err, GenaiError::ProcessingFailed(_)), "{err:?}");
    assert!(!err.is_retryable(), "a failed file never recovers: {err:?}");
    assert!(err.to_string().contains("transcoding failed"), "{err}");
}

// =============================================================================
// Auto-function loop
// =============================================================================

#[tokio::test]
async fn auto_functions_stop_at_max_loops() {
    let stub = Stub::start(|_, n| {
        Reply::json(
            200,
            function_call_response(&format!("int-{n}"), &format!("call-{n}"), "svc_fn"),
        )
    })
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("loop forever")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .with_max_function_call_loops(2)
        .create_with_auto_functions()
        .await
        .unwrap();

    assert!(result.reached_max_loops);
    assert_eq!(result.executions.len(), 2);
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    // The second round sends the first round's result, chained to it.
    let second = requests[1].json();
    assert_eq!(second["previous_interaction_id"], "int-0");
    assert_eq!(second["input"][0]["type"], "function_result");
    assert_eq!(second["input"][0]["call_id"], "call-0");
}

/// The streaming loop hands each round's response to its
/// `ExecutingFunctions` event and keeps only the final round's for
/// `MaxLoopsReached` (#498).
#[tokio::test]
async fn streaming_auto_functions_stop_at_max_loops() {
    let stub = Stub::start(|_, n| {
        Reply::sse(&[&format!(
            "data: {{\"event_type\":\"interaction.completed\",\"interaction\":{}}}\n\n",
            function_call_response(&format!("int-{n}"), &format!("call-{n}"), "svc_fn")
        )])
    })
    .await;

    let events: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("loop forever")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .with_max_function_call_loops(2)
        .create_stream_with_auto_functions()
        .map(|event| event.unwrap().chunk)
        .collect()
        .await;

    let executing: Vec<_> = events
        .iter()
        .filter_map(|chunk| match chunk {
            AutoFunctionStreamChunk::ExecutingFunctions { response, .. } => response.id.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(executing, ["int-0", "int-1"], "{events:?}");
    let Some(AutoFunctionStreamChunk::MaxLoopsReached(last)) = events.last() else {
        panic!("the stream ends with MaxLoopsReached: {events:?}");
    };
    assert_eq!(last.id.as_deref(), Some("int-1"));
    assert_eq!(stub.requests().len(), 2);
}

/// One `arguments_delta` SSE event carrying `piece`.
fn arguments_event(piece: &str) -> String {
    let event = json!({"event_type": "step.delta", "index": 0,
        "delta": {"type": "arguments_delta", "arguments": piece}});
    format!("data: {event}\n\n")
}

/// `stream_function_call_arguments` splits a call's arguments anywhere. The
/// loop passes on every piece and runs the function once, on the whole. Each
/// network read here is 7 bytes, so characters are split across reads too.
#[tokio::test]
async fn streaming_auto_functions_join_arguments_that_arrive_in_pieces() {
    let arguments = r#"{"note":"Tab\t, quote \", \ud83d\ude00 and 日本語 😀"}"#;
    let mut body = String::from(
        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"function_call\",\"id\":\"call-1\",\"name\":\"svc_fn\",\"arguments\":{}}}\n\n",
    );
    for piece in arguments.chars() {
        body.push_str(&arguments_event(&piece.to_string()));
    }
    body.push_str("data: {\"event_type\":\"step.stop\",\"index\":0}\n\ndata: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"requires_action\"}}\n\n");
    let mut first = Reply::sse(&[]);
    first.parts = body
        .as_bytes()
        .chunks(7)
        .map(|part| (Duration::ZERO, part.to_vec()))
        .collect();
    let stub = Stub::replying(vec![
        first,
        Reply::sse(&[
            "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-2\",\"status\":\"completed\"}}\n\n",
        ]),
    ])
    .await;

    let events: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .with_stream_function_call_arguments(true)
        .create_stream_with_auto_functions()
        .map(|event| event.unwrap().chunk)
        .collect()
        .await;

    let mut streamed = String::new();
    let mut executions = Vec::new();
    for chunk in events {
        match chunk {
            AutoFunctionStreamChunk::Delta { delta, .. } => {
                streamed.push_str(delta.as_arguments_delta().unwrap());
            }
            AutoFunctionStreamChunk::FunctionResults(results) => executions.extend(results),
            _ => {}
        }
    }
    assert_eq!(streamed, arguments);
    let [execution] = executions.as_slice() else {
        panic!("expected one execution: {executions:?}");
    };
    assert_eq!(
        execution.args,
        json!({"note": "Tab\t, quote \", 😀 and 日本語 😀"})
    );
    // Both rounds ask for pieces.
    for request in stub.requests() {
        let config = &request.json()["generation_config"];
        assert_eq!(config["stream_function_call_arguments"], true);
    }
}

/// The API answers `400 stream_function_call_arguments requires stream:
/// true`, naming a key the caller cannot set, so the crate says it first.
#[tokio::test]
async fn streamed_arguments_outside_a_stream_are_refused_without_a_request() {
    let stub = Stub::replying(vec![Reply::json(200, text_response("int-1", "hi"))]).await;
    let client = stub.client();
    let builder = |stream| {
        client
            .interaction()
            .with_model("test-model")
            .with_text("hi")
            .with_stream_function_call_arguments(stream)
    };

    for err in [
        builder(true).create().await.unwrap_err(),
        builder(true)
            .create_with_auto_functions()
            .await
            .unwrap_err(),
        client
            .execute(builder(true).build().unwrap())
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(&err, GenaiError::InvalidInput(m) if m.contains("create_stream()")),
            "{err:?}"
        );
    }
    assert!(stub.requests().is_empty());

    // `false` is what the API does without it, and it takes it anywhere.
    builder(false).create().await.unwrap();
    assert_eq!(stub.requests().len(), 1);
}

/// Drains an auto-function stream, or runs the loop without one, and returns
/// the names of the functions it ran.
async fn run_loop(
    builder: genai_rs::InteractionBuilder<'_>,
    streaming: bool,
) -> Result<Vec<String>, GenaiError> {
    let mut executions = Vec::new();
    if streaming {
        let mut stream = builder.create_stream_with_auto_functions();
        while let Some(event) = stream.next().await {
            if let AutoFunctionStreamChunk::FunctionResults(results) = event?.chunk {
                executions.extend(results);
            }
        }
    } else {
        executions = builder.create_with_auto_functions().await?.executions;
    }
    assert!(
        executions
            .iter()
            .all(genai_rs::FunctionExecutionResult::is_success),
        "{executions:?}"
    );
    Ok(executions.into_iter().map(|e| e.name).collect())
}

/// `response` as the call asks for it: whole, or as the stream that ends in
/// it.
fn round_reply(request: &Recorded, response: Value) -> Reply {
    if request.json()["stream"] != true {
        return Reply::json(200, response);
    }
    let mut events: Vec<Value> = Vec::new();
    for (index, step) in response["steps"].as_array().unwrap().iter().enumerate() {
        events.push(json!({"event_type": "step.start", "index": index, "step": step}));
        events.push(json!({"event_type": "step.stop", "index": index}));
    }
    events.push(json!({"event_type": "interaction.completed", "interaction": response}));
    let events: Vec<_> = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    Reply::sse(&events.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The API refuses a chained request with a system input whose `tools` are
/// not the previous interaction's. A function an earlier system input added
/// is registered but not among those, so discovery would declare it: the
/// loop repeats the stored `tools` instead, and still runs the function.
#[tokio::test]
async fn auto_functions_keep_the_previous_tools_with_a_chained_system_input() {
    let previous_tools = json!([
        {"type": "function", "name": "zebra", "description": "z",
            "parameters": {"type": "object", "properties": {}, "additionalProperties": false}},
        {"type": "google_search"},
        {"type": "function", "name": "aardvark", "description": "a",
            "parameters": {"type": "object", "properties": {}}},
    ]);
    for stored in [Some(previous_tools), None] {
        for (function, service) in [("mock_shared_tool", None), ("svc_fn", Some("svc_fn"))] {
            for streaming in [false, true] {
                let case = format!("{function}, streaming: {streaming}, stored: {stored:?}");
                let mut previous = text_response("int-0", "hi");
                if let Some(tools) = &stored {
                    previous["tools"] = tools.clone();
                }
                let stub = Stub::start(move |request, n| match n {
                    0 => Reply::json(200, previous.clone()),
                    1 => round_reply(request, function_call_response("int-1", "call-1", function)),
                    _ => round_reply(request, text_response("int-2", "done")),
                })
                .await;
                let client = stub.client();
                let mut builder = client
                    .interaction()
                    .with_model("test-model")
                    .with_previous_interaction("int-0")
                    .with_system_input("Reply in French.")
                    .with_text("hi");
                if let Some(name) = service {
                    builder = builder.with_tool_service(Arc::new(Service(vec![name])));
                }
                assert_eq!(
                    run_loop(builder, streaming).await.unwrap(),
                    [function],
                    "{case}"
                );

                let requests = stub.requests();
                assert_eq!(requests.len(), 3, "{case}");
                assert_eq!(requests[0].method, "GET", "{case}");
                assert_eq!(requests[0].target, "/v1beta/interactions/int-0", "{case}");
                for round in &requests[1..] {
                    assert_eq!(round.json().get("tools"), stored.as_ref(), "{case}");
                }
            }
        }
    }
}

/// The read above happens for that combination only.
#[tokio::test]
async fn auto_functions_read_the_previous_interaction_only_for_a_chained_system_input() {
    let stub = Stub::start(|request, _| round_reply(request, text_response("int-1", "done"))).await;
    let client = stub.client();
    let start = || {
        client
            .interaction()
            .with_model("test-model")
            .with_text("hi")
            .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
    };
    for streaming in [false, true] {
        for builder in [
            start().with_system_input("Reply in French."),
            start().with_previous_interaction("int-0"),
            start()
                .with_previous_interaction("int-0")
                .with_system_input("Reply in French.")
                .with_google_search(),
        ] {
            run_loop(builder, streaming).await.unwrap();
        }
    }
    let requests = stub.requests();
    assert_eq!(requests.len(), 6);
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert!(declared_function_names(request).contains(&"svc_fn".to_string()));
    }
}

/// A failed read is the call's error, and no round is sent. With no round
/// allowed, nothing is read either.
#[tokio::test]
async fn auto_functions_fail_when_the_previous_tools_cannot_be_read() {
    for streaming in [false, true] {
        let stub = Stub::start(|_, _| {
            Reply::json(
                404,
                json!({"error": {"message": "gone", "code": "not_found"}}),
            )
        })
        .await;
        let client = stub.client();
        let start = || {
            client
                .interaction()
                .with_model("test-model")
                .with_previous_interaction("int-0")
                .with_system_input("Reply in French.")
                .with_text("hi")
        };
        let err = run_loop(start().with_max_function_call_loops(0), streaming)
            .await
            .unwrap_err();
        assert!(matches!(err, GenaiError::InvalidInput(_)), "{err:?}");
        assert!(stub.requests().is_empty());

        let err = run_loop(start(), streaming).await.unwrap_err();
        assert!(
            matches!(
                err,
                GenaiError::Api {
                    status_code: 404,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(stub.requests().len(), 1);
    }
}

/// `with_timeout()` bounds that read as it does a round.
#[tokio::test(start_paused = true)]
async fn auto_functions_timeout_applies_to_reading_the_previous_tools() {
    let (gate, release) = hold_clock();
    let stub = Stub::start(move |_, _| {
        release();
        Reply::json(200, text_response("int-0", "late")).delayed(Duration::from_secs(2))
    })
    .await;
    let started = tokio::time::Instant::now();
    let err = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_previous_interaction("int-0")
        .with_system_input("Reply in French.")
        .with_text("hi")
        .with_timeout(Duration::from_millis(100))
        .create_with_auto_functions()
        .await
        .unwrap_err();
    gate.await.unwrap();
    assert!(matches!(err, GenaiError::Timeout(_)), "{err:?}");
    assert_eq!(started.elapsed(), Duration::from_millis(100));
    assert_eq!(stub.requests()[0].method, "GET");
}

/// Observed live 2026-10-01: on the second user turn of a non-streamed
/// chain the API names a declared function's call `default_api:<name>`.
#[tokio::test]
async fn auto_functions_resolve_default_api_namespaced_calls() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            function_call_response("int-1", "call-1", "default_api:svc_fn"),
        ),
        Reply::json(200, text_response("int-2", "done")),
    ])
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_with_auto_functions()
        .await
        .unwrap();

    let [execution] = result.executions.as_slice() else {
        panic!("expected one execution: {:?}", result.executions);
    };
    assert_eq!(execution.name, "svc_fn");
    assert_eq!(execution.result, json!({"source": "service"}));
    // The result goes back under the call's own name.
    let second = stub.requests()[1].json();
    assert_eq!(second["input"][0]["name"], "default_api:svc_fn");
    assert_eq!(second["input"][0]["call_id"], "call-1");
}

#[tokio::test]
async fn streaming_auto_functions_resolve_default_api_namespaced_calls() {
    let stub = Stub::replying(vec![
        Reply::sse(&[
            "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"function_call\",\"id\":\"call-1\",\"name\":\"default_api:svc_fn\",\"arguments\":{}}}\n\n",
            "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n",
            "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"requires_action\"}}\n\n",
        ]),
        Reply::sse(&[
            "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-2\",\"status\":\"completed\"}}\n\n",
        ]),
    ])
    .await;

    let events: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_stream_with_auto_functions()
        .collect()
        .await;

    let executions: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.as_ref().unwrap().chunk {
            AutoFunctionStreamChunk::FunctionResults(results) => Some(results),
            _ => None,
        })
        .flatten()
        .collect();
    let [execution] = executions.as_slice() else {
        panic!("expected one execution: {executions:?}");
    };
    assert_eq!(execution.name, "svc_fn");
    assert_eq!(execution.result, json!({"source": "service"}));
    let second = stub.requests()[1].json();
    assert_eq!(second["input"][0]["name"], "default_api:svc_fn");
}

/// An MCP call the server ran comes back with its result in the same
/// response (observed 2026-10-01); the loop runs only the client's call.
#[tokio::test]
async fn auto_functions_skip_calls_the_server_answered() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            json!({
                "id": "int-1",
                "status": "requires_action",
                "steps": [
                    {"type": "function_call", "id": "mcp-1", "name": "deepwiki:read_wiki_structure", "arguments": {}},
                    {"type": "function_result", "call_id": "mcp-1", "name": "deepwiki:read_wiki_structure", "result": {"result": "{}"}},
                    {"type": "function_call", "id": "call-1", "name": "svc_fn", "arguments": {}}
                ]
            }),
        ),
        Reply::json(200, text_response("int-2", "done")),
    ])
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_with_auto_functions()
        .await
        .unwrap();

    let names: Vec<_> = result.executions.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["svc_fn"]);
    let input = stub.requests()[1].json()["input"].clone();
    assert_eq!(input.as_array().map(Vec::len), Some(1), "{input}");
    assert_eq!(input[0]["call_id"], "call-1");
}

/// Only the `default_api` namespace is resolved: other prefixes name
/// server-side tools (`deepwiki:read_wiki_structure` for an MCP server).
#[tokio::test]
async fn auto_functions_do_not_resolve_other_namespaces() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            function_call_response("int-1", "call-1", "other:svc_fn"),
        ),
        Reply::json(200, text_response("int-2", "done")),
    ])
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_with_auto_functions()
        .await
        .unwrap();

    let [execution] = result.executions.as_slice() else {
        panic!("expected one execution: {:?}", result.executions);
    };
    assert_eq!(execution.name, "other:svc_fn");
    assert!(execution.is_error(), "{execution:?}");
}

/// An error whose `Display` leaves its cause to `source()`, as
/// `GenaiError::Http`'s does.
#[derive(Debug)]
struct Transport(std::io::Error);

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HTTP request error")
    }
}

impl std::error::Error for Transport {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

struct TransportFailure;

impl CallableFunction for TransportFailure {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("svc_transport_fails")
            .with_description("fails with a transport error")
            .build()
    }

    fn call(&self, _args: Value) -> FunctionFuture<'_> {
        Box::pin(async move {
            Err(FunctionError::ExecutionError(Box::new(Transport(
                std::io::Error::other("connection refused"),
            ))))
        })
    }
}

struct TransportFailureService;

impl ToolService for TransportFailureService {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        vec![Arc::new(TransportFailure)]
    }
}

/// A failed call sends the model the error and each cause below it
/// (D-049): with the error's `Display` alone it would read only "HTTP
/// request error".
#[tokio::test]
async fn auto_functions_tell_the_model_every_cause_of_a_failed_call() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            function_call_response("int-1", "call-1", "svc_transport_fails"),
        ),
        Reply::json(200, text_response("int-2", "done")),
    ])
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(TransportFailureService))
        .create_with_auto_functions()
        .await
        .unwrap();

    let error =
        json!({"error": "Function execution error: HTTP request error: connection refused"});
    let [execution] = result.executions.as_slice() else {
        panic!("expected one execution: {:?}", result.executions);
    };
    assert_eq!(execution.result, error);
    assert_eq!(stub.requests()[1].json()["input"][0]["result"], error);
}

#[tokio::test]
async fn auto_functions_with_zero_loops_is_an_error_without_a_request() {
    let stub = Stub::replying(vec![]).await;
    let err = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_max_function_call_loops(0)
        .create_with_auto_functions()
        .await
        .unwrap_err();
    assert!(matches!(err, GenaiError::InvalidInput(_)), "{err:?}");
    assert!(stub.requests().is_empty());
}

/// On the paused clock (#501), held until the stub has the request: the
/// only timers left are the 100 ms timeout and the stub's 2 s delay, so the
/// call ends at exactly 100 ms of virtual time.
#[tokio::test(start_paused = true)]
async fn auto_functions_timeout_applies_per_call() {
    let (gate, release) = hold_clock();
    let stub = Stub::start(move |_, _| {
        release();
        Reply::json(200, text_response("int-1", "late")).delayed(Duration::from_secs(2))
    })
    .await;
    let started = tokio::time::Instant::now();
    let err = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_timeout(Duration::from_millis(100))
        .create_with_auto_functions()
        .await
        .unwrap_err();
    gate.await.unwrap();
    assert!(
        matches!(err, GenaiError::Timeout(d) if d == Duration::from_millis(100)),
        "{err:?}"
    );
    assert_eq!(started.elapsed(), Duration::from_millis(100), "{err:?}");
}

#[tokio::test]
async fn service_function_shadows_the_registry_and_is_declared_once() {
    let stub = Stub::replying(vec![
        Reply::json(
            200,
            function_call_response("int-1", "call-1", "mock_shared_tool"),
        ),
        Reply::json(200, text_response("int-2", "done")),
    ])
    .await;

    let result = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("use the tool")
        .with_tool_service(Arc::new(Service(vec!["mock_shared_tool"])))
        .create_with_auto_functions()
        .await
        .unwrap();
    assert!(!result.reached_max_loops);

    let requests = stub.requests();
    let declared = declared_function_names(&requests[0]);
    assert_eq!(
        declared.iter().filter(|n| *n == "mock_shared_tool").count(),
        1,
        "{declared:?}"
    );
    // The service implementation ran, not the registry one.
    assert_eq!(
        requests[1].json()["input"][0]["result"],
        json!({"source": "service"})
    );
}

#[tokio::test]
async fn tool_service_functions_are_declared_alongside_explicit_tools() {
    let stub = Stub::replying(vec![Reply::json(200, text_response("int-1", "ok"))]).await;

    stub.client()
        .interaction()
        .with_model("test-model")
        .with_text("search and compute")
        .with_google_search()
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_with_auto_functions()
        .await
        .unwrap();

    let request = &stub.requests()[0];
    let tools = request.json()["tools"].clone();
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "google_search"),
        "{tools}"
    );
    // Explicit tools replace registry discovery, but not the service.
    assert_eq!(declared_function_names(request), ["svc_fn"]);
}

#[tokio::test]
async fn streaming_auto_functions_surface_in_stream_errors() {
    let stub = Stub::replying(vec![Reply::sse(&[
        "data: {\"event_type\":\"interaction.created\",\"interaction\":{\"id\":\"int-1\",\"status\":\"in_progress\"}}\n\n",
        "data: {\"event_type\":\"error\",\"error\":{\"message\":\"backend overloaded\",\"code\":\"unavailable\"}}\n\n",
    ])])
    .await;

    let events: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .create_stream_with_auto_functions()
        .collect()
        .await;

    let last = events.last().expect("at least one item");
    match last {
        Err(GenaiError::Stream { message, code }) => {
            assert_eq!(message, "backend overloaded");
            assert_eq!(code.as_deref(), Some("unavailable"));
        }
        other => panic!("expected GenaiError::Stream, got {other:?}"),
    }
    assert!(events.iter().all(
        |e| !matches!(e, Ok(ev) if matches!(ev.chunk, AutoFunctionStreamChunk::Complete { .. }))
    ),);
}

/// The auto-function stream passes on a `step.delta` event's unread keys
/// in its `Delta` chunk's `extra`, and an event of a type the crate does
/// not know as an `Unknown` chunk with its JSON and id, then goes on to the
/// round's completion (#504 I-11), whose `interaction.completed` event's
/// unread keys come on the `Complete` chunk's `extra`.
#[tokio::test]
async fn streaming_auto_functions_pass_on_unread_keys_and_unknown_events() {
    let stub = Stub::replying(vec![Reply::sse(&[
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"Hi\"},\"future_key\":{\"a\":1},\"event_id\":\"evt-1\"}\n\n",
        "data: {\"event_type\":\"interaction.paused\",\"reason\":\"maintenance\",\"event_id\":\"evt-2\"}\n\n",
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"completed\"},\"future_summary\":{\"b\":[2]},\"event_id\":\"evt-3\"}\n\n",
    ])])
    .await;

    let events: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .create_stream_with_auto_functions()
        .collect()
        .await;

    let events: Vec<&AutoFunctionStreamEvent> =
        events.iter().map(|e| e.as_ref().unwrap()).collect();
    let [delta, unknown, complete] = events.as_slice() else {
        panic!("expected a delta, the unknown event and the completion: {events:?}");
    };
    let AutoFunctionStreamChunk::Delta {
        delta: payload,
        extra,
    } = &delta.chunk
    else {
        panic!("{delta:?}");
    };
    assert_eq!(payload.as_text(), Some("Hi"));
    assert_eq!(extra.get("future_key"), Some(&json!({"a": 1})), "{extra:?}");
    assert_eq!(unknown.unknown_chunk_type(), Some("interaction.paused"));
    assert_eq!(unknown.unknown_data().unwrap()["reason"], "maintenance");
    assert_eq!(unknown.event_id.as_deref(), Some("evt-2"));
    let AutoFunctionStreamChunk::Complete { response, extra } = &complete.chunk else {
        panic!("{complete:?}");
    };
    assert_eq!(response.id.as_deref(), Some("int-1"));
    assert_eq!(
        extra,
        &json!({"future_summary": {"b": [2]}})
            .as_object()
            .unwrap()
            .clone(),
        "the event's id and type are not in it"
    );
    assert_eq!(complete.event_id.as_deref(), Some("evt-3"));
}

/// A round that calls functions passes on its `interaction.completed`
/// event's unread keys in its `ExecutingFunctions` chunk's `extra`, and the
/// round that ends the loop its own in `Complete`'s, each round's keys on
/// its own chunk (D-054).
#[tokio::test]
async fn streaming_auto_functions_pass_on_each_rounds_completed_keys() {
    let calling_round = json!({
        "event_type": "interaction.completed",
        "interaction": function_call_response("int-1", "call-1", "svc_fn"),
        "future_summary": {"round": 1},
    });
    let final_round = json!({
        "event_type": "interaction.completed",
        "interaction": text_response("int-2", "done"),
        "future_summary": {"round": 2},
    });
    let stub = Stub::replying(vec![
        Reply::sse(&[&format!("data: {calling_round}\n\n")]),
        Reply::sse(&[&format!("data: {final_round}\n\n")]),
    ])
    .await;

    let chunks: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .create_stream_with_auto_functions()
        .map(|event| event.unwrap().chunk)
        .collect()
        .await;

    let [executing, results, complete] = chunks.as_slice() else {
        panic!("expected the calling round's two chunks and the completion: {chunks:?}");
    };
    let AutoFunctionStreamChunk::ExecutingFunctions {
        response,
        pending_calls,
        extra,
    } = executing
    else {
        panic!("{executing:?}");
    };
    assert_eq!(response.id.as_deref(), Some("int-1"));
    assert_eq!(pending_calls[0].id, "call-1");
    assert_eq!(
        extra,
        json!({"future_summary": {"round": 1}}).as_object().unwrap(),
        "the event's type is not in it"
    );
    assert!(
        matches!(results, AutoFunctionStreamChunk::FunctionResults(r) if r.len() == 1),
        "{results:?}"
    );
    let AutoFunctionStreamChunk::Complete { response, extra } = complete else {
        panic!("{complete:?}");
    };
    assert_eq!(response.id.as_deref(), Some("int-2"));
    assert_eq!(
        extra,
        json!({"future_summary": {"round": 2}}).as_object().unwrap()
    );
}

/// A loop that ends at `max_function_call_loops` ends after a round that
/// called functions: that round's `interaction.completed` keys come on its
/// `ExecutingFunctions`, before `MaxLoopsReached`, which the loop makes
/// with no event behind it.
#[tokio::test]
async fn streaming_auto_functions_at_max_loops_pass_on_the_last_rounds_completed_keys() {
    let stub = Stub::start(|_, n| {
        let event = json!({
            "event_type": "interaction.completed",
            "interaction": function_call_response(&format!("int-{n}"), &format!("call-{n}"), "svc_fn"),
            "future_summary": {"round": n},
        });
        Reply::sse(&[&format!("data: {event}\n\n")])
    })
    .await;

    let chunks: Vec<_> = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("loop forever")
        .with_tool_service(Arc::new(Service(vec!["svc_fn"])))
        .with_max_function_call_loops(2)
        .create_stream_with_auto_functions()
        .map(|event| event.unwrap().chunk)
        .collect()
        .await;

    let extras: Vec<_> = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            AutoFunctionStreamChunk::ExecutingFunctions { extra, .. } => {
                Some(extra["future_summary"].clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        extras,
        [json!({"round": 0}), json!({"round": 1})],
        "{chunks:?}"
    );
    let [
        ..,
        last_executing,
        _,
        AutoFunctionStreamChunk::MaxLoopsReached(last),
    ] = chunks.as_slice()
    else {
        panic!("the stream ends on the last round's chunks and MaxLoopsReached: {chunks:?}");
    };
    assert!(
        matches!(last_executing, AutoFunctionStreamChunk::ExecutingFunctions { response, .. } if response.id == last.id),
        "{last_executing:?}"
    );
    assert_eq!(last.id.as_deref(), Some("int-1"));
}

/// The live tests' `consume_auto_function_stream` records an unknown event
/// and reads on, as `consume_stream` does. The auto-function stream passes
/// one on now, so a helper that panicked on it would fail every live
/// auto-function test the day the API sends a new event type mid-round.
#[tokio::test]
async fn the_live_auto_function_helper_records_an_unknown_event() {
    let stub = Stub::replying(vec![Reply::sse(&[
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"Hi\"}}\n\n",
        "data: {\"event_type\":\"interaction.paused\",\"reason\":\"maintenance\"}\n\n",
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"int-1\",\"status\":\"completed\"}}\n\n",
    ])])
    .await;

    let stream = stub
        .client()
        .interaction()
        .with_model("test-model")
        .with_text("hi")
        .create_stream_with_auto_functions();
    let result = common::consume_auto_function_stream(stream).await;

    assert_eq!(result.unknown_event_types, ["interaction.paused"]);
    assert_eq!(result.collected_text, "Hi");
    assert!(result.final_response.is_some(), "{result:?}");
}

/// `with_read_timeout` ends a stream whose connection goes quiet: the first
/// event arrives, then nothing, and the stream fails instead of waiting
/// forever.
///
/// On the paused clock (#501). The clock is held until the first event is
/// in hand, so no timer can fire while it travels over localhost (under
/// load, auto-advance used to fire the read timeout before it was read).
/// Once released, the only timers are the stub's 30 s stall and the read
/// timeout, so the timeout fires first, in virtual time, on any runner.
/// (reqwest ends it about 550 ms after the first event, not 300: when its
/// read timer starts is reqwest's business, so only the bounds are
/// asserted.)
#[tokio::test(start_paused = true)]
async fn read_timeout_ends_a_stalled_stream() {
    let (gate, release) = hold_clock();
    let mut reply = Reply::sse(&[
        &format!("data: {}\n\n", delta_event("first")),
        &format!("data: {}\n\n", delta_event("never")),
    ]);
    // No delay before the first part: the held clock would never pass it.
    reply.parts[0].0 = Duration::ZERO;
    reply.parts[1].0 = Duration::from_secs(30);
    let stub = Stub::replying(vec![reply]).await;
    let client = Client::builder("test-key".to_string())
        .with_base_url(&stub.base_url)
        .with_read_timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let request = client
        .interaction()
        .with_model("test-model")
        .with_text("Hi")
        .build()
        .unwrap();

    let mut stream = client.execute_stream(request);
    let first = stream.next().await;
    release();
    let started = tokio::time::Instant::now();
    let rest: Vec<_> = stream.collect().await;
    gate.await.unwrap();

    assert!(matches!(first, Some(Ok(_))), "{first:?}");
    // At least the read timeout, and long before the stalled part's 30 s.
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(300) && elapsed < Duration::from_secs(30),
        "ended {elapsed:?} after the first event: {rest:?}"
    );
    // A stall mid-body is a cut-off stream like any other, with the
    // timed-out transport error as its source.
    assert!(
        matches!(
            rest.as_slice(),
            [Err(GenaiError::StreamInterrupted { source: Some(e), .. })] if e.is_timeout()
        ),
        "{rest:?}"
    );
    assert!(rest[0].as_ref().unwrap_err().is_retryable());
}

#[tokio::test]
async fn an_error_body_cut_short_says_why() {
    // #568: the message named the failed read, not its cause.
    let stub = Stub::start(|_, _| {
        let mut reply = Reply::text(400, "half a bo").header("content-length", "1000");
        reply.content_length = false;
        reply
    })
    .await;
    let error = stub
        .client()
        .interactions()
        .get("some-id")
        .await
        .expect_err("a 400 is an error");
    let GenaiError::Api { message, .. } = &error else {
        panic!("expected an Api error: {error:?}");
    };
    let (_, cause) = message
        .split_once("Failed to read error body: ")
        .unwrap_or_else(|| panic!("{message}"));
    assert!(cause.contains(": "), "no cause below the read: {message}");
}
