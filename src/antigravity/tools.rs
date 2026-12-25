//! Custom-tool dispatch: runs the agent's own tools for the harness's
//! `ToolCall`s, and shapes what they return.

use crate::function_calling::{CallableFunction, FunctionError};
use crate::{FunctionDeclaration, ToolService};
use serde_json::{Value, json};
use std::sync::Arc;

use super::protocol;

/// Owns the agent's custom tools and executes harness tool calls.
///
/// Only the tools registered with the builder (`add_tool`,
/// `add_tool_service`) are declared to the harness, and only those run: a
/// call for any other name is an error the model sees.
pub(crate) struct ToolDispatcher {
    /// In the order they were added.
    tools: Vec<(FunctionDeclaration, Arc<dyn CallableFunction>)>,
}

impl std::fmt::Debug for ToolDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.tools.iter().map(|(d, _)| d.name()).collect();
        f.debug_struct("ToolDispatcher")
            .field("tools", &names)
            .finish()
    }
}

impl ToolDispatcher {
    pub(crate) fn new(
        tools: &[Arc<dyn CallableFunction>],
        services: &[Arc<dyn ToolService>],
    ) -> Self {
        let provided = services.iter().flat_map(ToolService::tools);
        let mut registered: Vec<(FunctionDeclaration, Arc<dyn CallableFunction>)> = Vec::new();
        for tool in tools.iter().cloned().chain(provided) {
            let declaration = tool.declaration();
            let same_name = registered
                .iter_mut()
                .find(|(known, _)| known.name() == declaration.name());
            if let Some(known) = same_name {
                tracing::warn!(
                    "Two custom tools are named '{}'; the last one added is used.",
                    declaration.name()
                );
                *known = (declaration, tool);
            } else {
                registered.push((declaration, tool));
            }
        }
        Self { tools: registered }
    }

    /// Whether any custom tools are registered.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Builds the harness `Tool` declarations for the init config.
    ///
    /// The parameter schema is the declaration's `FunctionParameters`
    /// serialized as a JSON *string* (the harness's `parameters_json_schema`
    /// wire format).
    pub(crate) fn harness_declarations(&self) -> Vec<protocol::Tool> {
        self.tools
            .iter()
            .map(|(declaration, _)| protocol::Tool {
                name: Some(declaration.name().to_string()),
                description: Some(declaration.description().to_string()),
                parameters_json_schema: Some(
                    serde_json::to_string(declaration.parameters())
                        .unwrap_or_else(|_| r#"{"type":"object"}"#.to_string()),
                ),
                response_json_schema: None,
            })
            .collect()
    }

    /// Runs a tool call. `Ok` is its result in the shape the harness takes:
    /// an object as it is, anything else as `{"result": ...}`. `Err` is the
    /// error for the model, which can react to it.
    ///
    /// The tool runs on a thread of its own (see [`run_tool`]), so a turn
    /// that ends can abandon it.
    pub(crate) async fn execute(&self, name: &str, args: Value) -> Result<Value, String> {
        let Some((_, tool)) = self.tools.iter().find(|(d, _)| d.name() == name) else {
            tracing::warn!("Harness called unregistered tool '{name}'.");
            return Err(format!("Tool '{name}' is not registered with this agent."));
        };
        match run_tool(Arc::clone(tool), args).await {
            Ok(Value::Object(map)) => Ok(Value::Object(map)),
            Ok(other) => Ok(json!({ "result": other })),
            Err(err) => {
                let error = crate::function_calling::error_for_model(&err);
                tracing::warn!("Tool '{name}' failed: {error}");
                Err(error)
            }
        }
    }
}

/// Runs a tool call on a thread of its own, from the runtime's blocking
/// pool.
///
/// A synchronous `#[tool]` fn runs its body directly inside `call`. On a
/// worker thread, a body that blocks can hold up the whole runtime, however
/// many workers it has: tokio wakes no second worker for a task a worker
/// spawns, and the blocked one may be the one that watches the sockets and
/// the timers. The harness ends a session whose socket is not read for
/// about five seconds.
///
/// Dropping the future abandons the call: an async tool is dropped at its
/// next `.await`, and a blocking body runs to completion with its result
/// discarded. A panicking tool is a failed one: the model gets the panic's
/// message as the tool's error.
async fn run_tool(tool: Arc<dyn CallableFunction>, args: Value) -> Result<Value, FunctionError> {
    let (_waiting, abandoned) = tokio::sync::oneshot::channel::<()>();
    let runtime = tokio::runtime::Handle::current();
    let call = tokio::task::spawn_blocking(move || {
        runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = abandoned => Err(FunctionError::ExecutionError("the call was abandoned".into())),
                result = tool.call(args) => result,
            }
        })
    });
    match call.await {
        Ok(result) => result,
        Err(e) if e.is_panic() => Err(FunctionError::ExecutionError(
            format!("the tool panicked: {}", panic_message(&*e.into_panic())).into(),
        )),
        Err(e) => Err(FunctionError::ExecutionError(Box::new(e))),
    }
}

/// What a panic said, when it said it in text.
pub(super) fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FunctionParameters;

    struct EchoTool;

    impl CallableFunction for EchoTool {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::new(
                "antigravity_echo".to_string(),
                "Echoes its input".to_string(),
                FunctionParameters::new(
                    "object".to_string(),
                    json!({"value": {"type": "string"}}),
                    vec!["value".to_string()],
                ),
            )
        }

        fn call(&self, args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move { Ok(json!({"echo": args["value"]})) })
        }
    }

    struct ScalarTool;

    impl CallableFunction for ScalarTool {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::new(
                "antigravity_scalar".to_string(),
                "Returns a scalar".to_string(),
                FunctionParameters::new("object".to_string(), json!({}), vec![]),
            )
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move { Ok(json!(42)) })
        }
    }

    struct FailingTool;

    impl CallableFunction for FailingTool {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::new(
                "antigravity_fails".to_string(),
                "Always fails".to_string(),
                FunctionParameters::new("object".to_string(), json!({}), vec![]),
            )
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move { Err(FunctionError::ArgumentMismatch("bad input".to_string())) })
        }
    }

    struct TestService;

    impl ToolService for TestService {
        fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
            vec![
                Arc::new(EchoTool),
                Arc::new(ScalarTool),
                Arc::new(FailingTool),
            ]
        }
    }

    fn dispatcher() -> ToolDispatcher {
        let services: Vec<Arc<dyn ToolService>> = vec![Arc::new(TestService)];
        ToolDispatcher::new(&[], &services)
    }

    #[test]
    fn test_harness_declarations_schema_is_json_string() {
        let d = dispatcher();
        let declarations = d.harness_declarations();
        assert_eq!(declarations.len(), 3);
        let echo = declarations
            .iter()
            .find(|t| t.name.as_deref() == Some("antigravity_echo"))
            .unwrap();
        assert_eq!(echo.description.as_deref(), Some("Echoes its input"));
        // The schema must be a JSON string that parses back to the object.
        let schema: Value =
            serde_json::from_str(echo.parameters_json_schema.as_ref().unwrap()).unwrap();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["properties"]["value"]["type"], "string");
        assert_eq!(schema["required"][0], "value");
    }

    #[tokio::test]
    async fn test_execute_object_result_passes_through() {
        let d = dispatcher();
        let result = d.execute("antigravity_echo", json!({"value": "hi"})).await;
        assert_eq!(result, Ok(json!({"echo": "hi"})));
    }

    #[tokio::test]
    async fn test_execute_scalar_result_is_wrapped() {
        let d = dispatcher();
        let result = d.execute("antigravity_scalar", json!({})).await;
        assert_eq!(result, Ok(json!({"result": 42})));
    }

    #[tokio::test]
    async fn test_execute_reports_a_failing_tool_as_an_error() {
        let d = dispatcher();
        let error = d.execute("antigravity_fails", json!({})).await.unwrap_err();
        assert!(error.contains("bad input"), "{error}");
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
            FunctionDeclaration::new(
                "antigravity_transport_fails".to_string(),
                "Fails with a transport error".to_string(),
                FunctionParameters::new("object".to_string(), json!({}), vec![]),
            )
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move {
                Err(FunctionError::ExecutionError(Box::new(Transport(
                    std::io::Error::other("connection refused"),
                ))))
            })
        }
    }

    struct TransportService;

    impl ToolService for TransportService {
        fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
            vec![Arc::new(TransportFailure)]
        }
    }

    #[tokio::test]
    async fn test_execute_error_tells_the_model_every_cause() {
        // The model gets the error and each cause below it (D-049): with the
        // error's `Display` alone it would read only "HTTP request error".
        let services: Vec<Arc<dyn ToolService>> = vec![Arc::new(TransportService)];
        let d = ToolDispatcher::new(&[], &services);
        let result = d.execute("antigravity_transport_fails", json!({})).await;
        assert_eq!(
            result.unwrap_err(),
            "Function execution error: HTTP request error: connection refused"
        );
    }

    #[tokio::test]
    async fn test_execute_refuses_a_tool_that_was_not_registered() {
        // "test_function_global" is in the crate's global `#[tool]`
        // registry, which this agent's tools do not include.
        let d = dispatcher();
        for name in ["never_registered", "test_function_global"] {
            let error = d.execute(name, json!({})).await.unwrap_err();
            assert!(error.contains("not registered"), "{error}");
        }
    }

    /// A tool that takes its name and answer from the test.
    struct Named(&'static str, Value);

    impl CallableFunction for Named {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::builder(self.0)
                .with_description(self.1.to_string())
                .build()
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move { Ok(self.1.clone()) })
        }
    }

    #[tokio::test]
    async fn test_an_added_tool_is_the_one_that_runs() {
        // A hand-written tool, in no registry.
        let d = ToolDispatcher::new(&[Arc::new(Named("by_hand", json!("ran-5120")))], &[]);
        let result = d.execute("by_hand", json!({})).await;
        assert_eq!(result, Ok(json!({"result": "ran-5120"})));
    }

    #[tokio::test]
    async fn test_an_object_with_an_error_key_is_a_result() {
        let report = json!({"error": "none found", "checked": 3});
        let d = ToolDispatcher::new(&[Arc::new(Named("lint", report.clone()))], &[]);
        assert_eq!(d.execute("lint", json!({})).await, Ok(report));
    }

    #[tokio::test]
    async fn test_the_last_tool_of_a_name_is_declared_and_run() {
        let d = ToolDispatcher::new(
            &[
                Arc::new(Named("twin", json!("first"))),
                Arc::new(Named("other", json!("other"))),
                Arc::new(Named("twin", json!("last"))),
            ],
            &[],
        );
        let declared: Vec<_> = d
            .harness_declarations()
            .into_iter()
            .map(|tool| (tool.name.unwrap(), tool.description.unwrap()))
            .collect();
        assert_eq!(
            declared,
            [
                ("twin".to_string(), "\"last\"".to_string()),
                ("other".to_string(), "\"other\"".to_string()),
            ]
        );
        let result = d.execute("twin", json!({})).await;
        assert_eq!(result, Ok(json!({"result": "last"})));
    }

    /// Reports that its body started, then blocks its thread until released
    /// (or 30s pass).
    #[derive(Clone)]
    struct BlockingTool {
        started: std::sync::mpsc::Sender<()>,
        release: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
    }

    impl CallableFunction for BlockingTool {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::new(
                "antigravity_blocks".to_string(),
                "Blocks its thread".to_string(),
                FunctionParameters::new("object".to_string(), json!({}), vec![]),
            )
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move {
                let _ = self.started.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(30));
                Ok(json!("released"))
            })
        }
    }

    struct BlockingService(BlockingTool);

    impl ToolService for BlockingService {
        fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
            vec![Arc::new(self.0.clone())]
        }
    }

    /// A dispatcher whose one tool, `antigravity_blocks`, blocks its thread.
    /// Returns it with the sender that releases the tool and the receiver
    /// that hears when the tool's body starts.
    fn blocking_dispatcher() -> (
        ToolDispatcher,
        std::sync::mpsc::Sender<()>,
        std::sync::mpsc::Receiver<()>,
    ) {
        let (started_tx, started) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        let tool = BlockingTool {
            started: started_tx,
            release: Arc::new(std::sync::Mutex::new(release_rx)),
        };
        let services: Vec<Arc<dyn ToolService>> = vec![Arc::new(BlockingService(tool))];
        (ToolDispatcher::new(&[], &services), release, started)
    }

    #[test]
    fn test_a_blocking_tool_does_not_hold_the_runtime() {
        // Regression: a body that blocked held a worker, and with it the
        // timer the turn deadline needs, wherever that was the only one.
        for mut builder in [
            tokio::runtime::Builder::new_current_thread(),
            tokio::runtime::Builder::new_multi_thread(),
        ] {
            let runtime = builder.worker_threads(1).enable_all().build().unwrap();
            let (d, release, started) = blocking_dispatcher();
            let elapsed = runtime.block_on(async move {
                // As the driver calls it: from a task.
                tokio::spawn(async move {
                    let start = std::time::Instant::now();
                    let limit = std::time::Duration::from_millis(200);
                    let call = d.execute("antigravity_blocks", json!({}));
                    let outcome = tokio::time::timeout(limit, call).await;
                    assert!(outcome.is_err(), "the timeout must win: {outcome:?}");
                    start.elapsed()
                })
                .await
                .unwrap()
            });
            started
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the tool's body never started");
            release.send(()).unwrap();
            assert!(
                elapsed < std::time::Duration::from_secs(5),
                "the timer fired late: {elapsed:?}"
            );
        }
    }

    #[test]
    fn test_dropping_the_runtime_waits_for_an_abandoned_blocking_tool() {
        // Pins the doc note on with_turn_timeout and in docs/ANTIGRAVITY.md:
        // an abandoned blocking body keeps its thread until it returns, and
        // dropping the runtime (the end of `#[tokio::main]`) waits for it.
        const HOLD: std::time::Duration = std::time::Duration::from_millis(500);
        let (d, release, started) = blocking_dispatcher();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let call = d.execute("antigravity_blocks", json!({}));
            // Abandon the call once its body is running, as the deadline does.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(100), call).await;
        });
        started
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the tool's body never started");
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(HOLD);
            release.send(()).unwrap();
        });
        let start = std::time::Instant::now();
        drop(runtime);
        let elapsed = start.elapsed();
        releaser.join().unwrap();
        assert!(
            elapsed >= HOLD - std::time::Duration::from_millis(50),
            "the runtime dropped in {elapsed:?} while an abandoned body still held a \
             thread; the runtime-drop note in the docs no longer holds"
        );
    }

    struct PanickingTool;

    impl CallableFunction for PanickingTool {
        fn declaration(&self) -> FunctionDeclaration {
            FunctionDeclaration::new(
                "antigravity_panics".to_string(),
                "Panics".to_string(),
                FunctionParameters::new("object".to_string(), json!({}), vec![]),
            )
        }

        fn call(&self, _args: Value) -> crate::FunctionFuture<'_> {
            Box::pin(async move {
                panic!("tool panic 4417");
            })
        }
    }

    struct PanickingService;

    impl ToolService for PanickingService {
        fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
            vec![Arc::new(PanickingTool)]
        }
    }

    #[tokio::test]
    async fn test_a_panicking_tool_is_a_tool_error() {
        let services: Vec<Arc<dyn ToolService>> = vec![Arc::new(PanickingService)];
        let d = ToolDispatcher::new(&[], &services);
        let error = d
            .execute("antigravity_panics", json!({}))
            .await
            .expect_err("an error for the model");
        assert!(error.contains("tool panic 4417"), "{error}");
    }

    #[test]
    fn test_a_dispatcher_without_tools_is_empty() {
        assert!(ToolDispatcher::new(&[], &[]).is_empty());
        assert!(!dispatcher().is_empty());
    }
}
