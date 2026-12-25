use super::*;

#[test]
fn stall_diagnosis_names_unrecognized_main_trajectory_states() {
    // The scenario nobody reproduces on purpose: the harness renames
    // the terminal state, the Evergreen path absorbs it as Unknown,
    // and the turn runs to its timeout. Pin that the timeout message
    // names the culprit instead of reporting a bare stall.
    let unknown: TrajectoryState =
        serde_json::from_value(serde_json::json!("STATE_SUPER_IDLE")).unwrap();
    assert!(unknown.is_unknown(), "fixture must be an Unknown variant");

    let mut turn = TurnState::default();
    turn.main_state(&protocol::TrajectoryStateUpdate {
        state: Some(unknown),
        ..Default::default()
    });
    let diagnosis = turn.stall_diagnosis("", None);
    assert!(
        diagnosis.contains("STATE_SUPER_IDLE"),
        "diagnosis must name the state, got: {diagnosis}"
    );
    assert!(
        diagnosis.contains("version mismatch"),
        "diagnosis must point at the likely cause, got: {diagnosis}"
    );
}

#[test]
fn stall_diagnosis_of_a_clean_turn_is_the_plain_operation() {
    assert_eq!(TurnState::default().stall_diagnosis("", None), "agent turn");
}

#[test]
fn stall_diagnosis_names_a_harness_side_input_rejection() {
    // What every turn against 0.1.18 looked like before the userInput
    // fix: no trajectory events at all, and the only evidence on the
    // harness's stderr. Verbatim from that run.
    let stderr = "some earlier line\n\
         Failed to send InputEvent: failed to unmarshal InputEvent: proto: syntax \
         error (line 1:14): unexpected token \"hello\"\n\
         another line";
    let turn = TurnState::default();
    let diagnosis = turn.stall_diagnosis(stderr, None);
    assert!(
        diagnosis.contains("failed to unmarshal InputEvent"),
        "diagnosis must quote the harness's own line, got: {diagnosis}"
    );
    assert!(diagnosis.contains("version mismatch"), "got: {diagnosis}");
    // Unrelated stderr noise does not produce a diagnosis.
    assert_eq!(turn.stall_diagnosis("Stdin closed", None), "agent turn");
}

#[test]
fn stall_diagnosis_names_a_known_harness_version_mismatch() {
    let turn = TurnState::default();
    // The supported version, or an unknown one, adds nothing.
    assert_eq!(
        turn.stall_diagnosis("", Some(crate::antigravity::SUPPORTED_HARNESS_VERSION)),
        "agent turn"
    );
    let diagnosis = turn.stall_diagnosis("", Some("0.0.1"));
    assert!(
        diagnosis.contains("google-antigravity 0.0.1")
            && diagnosis.contains(crate::antigravity::SUPPORTED_HARNESS_VERSION),
        "got: {diagnosis}"
    );
}

#[test]
fn test_backend_status_reads_http_errors_on_system_steps_only() {
    let step = |source: &str, code: u32| -> StepUpdate {
        serde_json::from_value(serde_json::json!({
            "trajectoryId": "root", "stepIndex": 1, "state": "STATE_ERROR",
            "source": source,
            "error": {"errorMessage": "Agent execution terminated due to error.", "httpCode": code}
        }))
        .unwrap()
    };
    assert_eq!(backend_status(&step("SOURCE_SYSTEM", 503)), Some(503));
    assert_eq!(backend_status(&step("SOURCE_SYSTEM", 400)), Some(400));
    // gRPC's UNKNOWN, which 0.1.23 sends for a failed MCP load.
    assert_eq!(backend_status(&step("SOURCE_SYSTEM", 2)), None);
    assert_eq!(backend_status(&step("SOURCE_MODEL", 503)), None);
}

/// The error step harness 0.1.18 sends for a hook-denied call (from a
/// `LOUD_WIRE` capture): the verdict's reason verbatim in
/// `errorMessage`, a decorated copy in the error action, no tool action.
fn hook_denied_step(trajectory: &str, index: u32, reason: &str) -> StepUpdate {
    StepUpdate {
        trajectory_id: Some(trajectory.to_string()),
        step_index: Some(index),
        state: Some(StepState::Error),
        source: Some(StepSource::Model),
        error_message: Some(reason.to_string()),
        error: Some(protocol::ActionError {
            error_message: Some(format!("{reason} (\"denied by pre-tool hook: {reason}\")")),
            http_code: Some(0),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn test_stream_deltas_carry_only_the_models_own_output() {
    // Shapes verbatim from a 0.1.18 capture of one custom-tool turn.
    let step = |source, target, text: &str, thinking: &str| StepUpdate {
        source: Some(source),
        target: Some(target),
        text_delta: Some(text.to_string()),
        thinking_delta: Some(thinking.to_string()),
        ..Default::default()
    };
    // The user's own prompt, echoed back as step 0.
    let echo = step(
        StepSource::User,
        StepTarget::Model,
        "What's the weather?",
        "",
    );
    assert_eq!(stream_deltas(&echo), (None, None));
    // A tool step's summary label, with the model's reasoning before it.
    let tool = step(
        StepSource::Model,
        StepTarget::Environment,
        "Weather check",
        "I should call the tool",
    );
    assert_eq!(stream_deltas(&tool), (Some("I should call the tool"), None));
    // The answer itself.
    let answer = step(StepSource::Model, StepTarget::User, "It is 17C.", "");
    assert_eq!(stream_deltas(&answer), (None, Some("It is 17C.")));
}

fn widget_denial() -> HookDenial {
    HookDenial {
        trajectory_id: Some("root".to_string()),
        reason: "no widgets".to_string(),
        name: "mcp_widgets_lookup".to_string(),
        args: serde_json::json!({"widget": "flange"}),
    }
}

#[test]
fn test_hook_denial_marks_its_error_step_denied() {
    let mut turn = TurnState::default();
    turn.hook_denials.push(widget_denial());

    // A different trajectory's error with the same text is not ours.
    assert!(
        turn.take_hook_denial(&hook_denied_step("sub", 1, "no widgets"))
            .is_none()
    );
    // An unrelated error in the right trajectory is not ours either.
    assert!(
        turn.take_hook_denial(&hook_denied_step("root", 1, "quota"))
            .is_none()
    );
    // The matching step claims it, exactly once.
    let step = hook_denied_step("root", 1, "no widgets");
    let denial = turn.take_hook_denial(&step).expect("our denial");
    assert_eq!(denial.reason, "no widgets");
    assert_eq!(denial.name, "mcp_widgets_lookup");
    assert!(turn.take_hook_denial(&step).is_none(), "claimed once");
}

#[test]
fn test_hook_denied_step_surfaces_as_a_named_denied_tool_action() {
    // The harness's error step for a denied call carries no action, so the
    // stream names the call from the denial (WP5 follow-up: it used to read
    // "error").
    let mut turn = TurnState::default();
    turn.hook_denials.push(widget_denial());
    let step = hook_denied_step("root", 1, "no widgets");
    turn.step(&step, &TrajectoryRef::default(), true).unwrap();
    let Some(AgentEvent::ToolAction {
        action, decision, ..
    }) = turn.events.first()
    else {
        panic!("expected a ToolAction");
    };
    assert_eq!(action.tool_name(), "mcp_widgets_lookup");
    assert_eq!(action.args()["widget"], "flange");
    assert_eq!(decision.denial_reason(), Some("no widgets"));
}

#[test]
fn test_error_state_step_drops_text_and_thought_deltas() {
    // #493 item 8: harness 0.1.23 streams a denial's text as the delta of
    // a SOURCE_MODEL / TARGET_USER error step (captured 2026-11-05).
    let step: StepUpdate = serde_json::from_value(serde_json::json!({
        "trajectoryId": "root", "stepIndex": 1, "state": "STATE_ERROR",
        "source": "SOURCE_MODEL", "target": "TARGET_USER",
        "errorMessage": "static-deny-reason-55",
        "textDelta": "static-deny-reason-55 (\"denied by pre-tool hook: static-deny-reason-55\")",
        "thinkingDelta": "partial thought"
    }))
    .unwrap();
    assert_eq!(stream_deltas(&step), (None, None));
    // The same step done streams as before.
    let mut done = step.clone();
    done.state = Some(StepState::Done);
    assert_eq!(
        stream_deltas(&done),
        (
            Some("partial thought"),
            Some("static-deny-reason-55 (\"denied by pre-tool hook: static-deny-reason-55\")")
        )
    );
}

// -------------------------------------------------------------------
// Error severity classification (Item: classify harness error severity)
// -------------------------------------------------------------------

#[test]
fn test_classify_error_severity() {
    // No code / retryable / non-fatal codes → transient noise.
    assert_eq!(classify_error_severity(None), ErrorSeverity::Transient);
    assert_eq!(classify_error_severity(Some(500)), ErrorSeverity::Transient);
    assert_eq!(classify_error_severity(Some(429)), ErrorSeverity::Transient);
    // #556: a 503 stays transient. Harness 0.1.23 sends the same error step
    // for a 503 it is about to retry as for one with no retries left.
    assert_eq!(classify_error_severity(Some(503)), ErrorSeverity::Transient);
    // Fatal model-backend codes that reached the event path are serious.
    for code in FATAL_HTTP_CODES {
        assert_eq!(classify_error_severity(Some(code)), ErrorSeverity::Severe);
    }
}

#[test]
fn test_a_subagents_finish_and_thoughts_are_not_the_agents() {
    let step = |trajectory: &str, index: u32, output: &str, thinking: &str| -> StepUpdate {
        serde_json::from_value(serde_json::json!({
            "trajectoryId": trajectory, "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_MODEL", "target": "TARGET_ENVIRONMENT",
            "finish": {"outputString": output}, "thinking": thinking
        }))
        .unwrap()
    };
    let whose = TrajectoryRef::default();
    let mut turn = TurnState::default();
    let main = step("root", 1, r#"{"from": "agent"}"#, "agent thought");
    turn.step(&main, &whose, true).unwrap();
    // The subagent's comes last.
    let sub = step("sub", 1, r#"{"from": "subagent"}"#, "subagent thought");
    turn.step(&sub, &whose, false).unwrap();
    let response = turn.take_response();
    assert_eq!(
        response.structured_output(),
        Some(&serde_json::json!({"from": "agent"}))
    );
    assert_eq!(response.thoughts(), "agent thought");
}
