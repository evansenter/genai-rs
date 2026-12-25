//! When a turn ends: with the last subagent that owes it a report, and as a
//! failure when the harness dropped its input.

use super::*;

impl Session {
    fn nested(&mut self, id: &str, parent: &str, state: &str) {
        self.update(json!({
            "trajectoryId": id, "parentTrajectoryId": parent, "depth": 2, "state": state
        }));
    }

    /// Chat 1 has a subagent `long` at work, and chat 2 is at work itself.
    fn beside_a_long_subagent() -> Self {
        let mut session = Self::at_work();
        session.sub("long", "STATE_RUNNING");
        session.answer(1, "interim");
        session.main("STATE_WAITING_FOR_SUBAGENTS");
        session.chat(2);
        session.main("STATE_RUNNING");
        session.user_echo(2);
        session
    }
}

// =============================================================================
// Subagents that owe no report
// =============================================================================

#[test]
fn test_a_nested_subagent_does_not_hold_the_turn() {
    // It reports to the subagent that delegated to it.
    let mut session = Session::beside_a_long_subagent();
    session.sub("mid", "STATE_RUNNING");
    session.nested("leaf", "mid", "STATE_RUNNING");
    session.answer(3, "waiting");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.sub("mid", "STATE_WAITING_FOR_SUBAGENTS");
    session.nested("leaf", "mid", "STATE_FULLY_IDLE");
    session.sub("mid", "STATE_RUNNING");
    assert!(session.end(2).is_none(), "mid is at work");
    session.main("STATE_RUNNING");
    session.sub("mid", "STATE_FULLY_IDLE");
    session.wake(4, "system", "Subagent mid has gone idle.");
    session.answer(5, "final");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(2).text(), "final");
    assert!(session.end(1).is_none(), "long is at work");
}

#[test]
fn test_a_subagent_the_model_stopped_does_not_hold_the_turn() {
    let mut session = Session::beside_a_long_subagent();
    session.sub("sub", "STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.answer(3, "stopped it");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(2).text(), "stopped it");
}

#[test]
fn test_a_subagent_heard_through_its_message_ends_the_turn_at_rest() {
    // Its end is not reported, and the main trajectory rests as it ends.
    let mut session = Session::beside_a_long_subagent();
    session.sub("sub", "STATE_RUNNING");
    session.answer(3, "waiting");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(4, "sub", "found it");
    session.answer(5, "final");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert!(session.end(2).is_none(), "it may write again");
    session.sub("sub", "STATE_FULLY_IDLE");
    assert_eq!(session.response(2).text(), "final");
}

#[test]
fn test_a_subagent_that_fails_after_its_message_is_still_reported() {
    let mut session = Session::beside_a_long_subagent();
    session.sub("sub", "STATE_RUNNING");
    session.answer(3, "waiting");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(4, "sub", "found it");
    session.answer(5, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.update(json!({
        "trajectoryId": "sub", "parentTrajectoryId": "root", "state": "STATE_FULLY_IDLE",
        "error": "Error 400"
    }));
    assert!(session.end(2).is_none(), "the report is on its way");
    session.main("STATE_RUNNING");
    session.wake(
        6,
        "system",
        "The subagent with id \"sub\" encountered an error.",
    );
    session.answer(7, "it failed");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(2).text(), "it failed");
}

#[test]
fn test_a_message_before_a_failure_does_not_stand_for_its_report() {
    // The subagent writes, fails, and gets more work from chat 2, before the
    // model hears any of it.
    let mut session = Session::beside_a_long_subagent();
    let failure = json!({
        "trajectoryId": "long", "parentTrajectoryId": "root", "state": "STATE_FULLY_IDLE",
        "error": "Error 400"
    });
    session.update(failure);
    session.sub("long", "STATE_RUNNING");
    session.wake(3, "long", "a word");
    session.wake(
        4,
        "system",
        "The subagent with id \"long\" encountered an error.",
    );
    session.answer(5, "both");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(1).text(), "interim");
    assert!(session.end(2).is_none(), "long works for it now");
    session.main("STATE_RUNNING");
    session.sub("long", "STATE_FULLY_IDLE");
    session.wake(6, "system", "Subagent long has gone idle.");
    session.answer(7, "final");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(2).text(), "final");
}

#[test]
fn test_a_subagent_stopped_at_rest_is_forgotten_as_the_run_ends() {
    // The harness (0.1.24) says nothing more of it.
    let mut session = Session::at_work();
    session.sub("mid", "STATE_RUNNING");
    session.sub("mid", "STATE_WAITING_FOR_TASKS");
    session.answer(1, "stopped it");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "stopped it");
    assert!(session.segments.subagents.is_empty());
}

#[test]
fn test_a_subagents_refused_model_call_leaves_the_turn_and_the_session() {
    for status in [400, 401, 403] {
        let mut session = Session::at_work();
        session.sub("sub", "STATE_RUNNING");
        session.answer(1, "waiting");
        session.main("STATE_WAITING_FOR_SUBAGENTS");
        session.step(system_error_step("sub", Some("root"), Some(1), status));
        assert!(session.over.is_empty(), "{status}");
        assert!(session.end(1).is_none(), "{status}");
        session.main("STATE_RUNNING");
        session.wake(
            2,
            "system",
            "The subagent with id \"sub\" encountered an error.",
        );
        session.update(json!({
            "trajectoryId": "sub", "parentTrajectoryId": "root", "state": "STATE_FULLY_IDLE",
            "error": "refused"
        }));
        session.answer(3, "did it myself");
        session.main("STATE_FULLY_IDLE");
        let response = session.response(1);
        assert_eq!(response.text(), "did it myself");
        assert_eq!(response.errors().len(), 1, "{status}");
    }
}

// =============================================================================
// Inputs the model never saw
// =============================================================================

#[test]
fn test_an_input_the_harness_drops_fails_its_turn_and_the_session() {
    // Chat 2 arrives just as the subagent's report starts a run: the harness
    // (0.1.24) echoes it, goes idle, and closes the connection.
    let mut session = Session::delegating();
    session.chat(2);
    session.sub("sub", "STATE_FULLY_IDLE");
    session.main("STATE_RUNNING");
    session.wake(2, "system", "Subagent sub has gone idle.");
    session.user_echo(3);
    session.main("STATE_FULLY_IDLE");
    let (kind, message) = session.failure(2);
    assert_eq!(kind, TurnFailure::Trajectory);
    assert!(message.contains("without asking the model"), "{message}");
    assert_eq!(session.over, [TurnFailure::Trajectory]);
    assert_eq!(session.response(1).text(), "interim");
}

#[test]
fn test_a_turn_that_ends_without_text_is_no_failure() {
    // On a tool's step, with a reason, or stopped.
    let mut on_a_tool = Session::at_work();
    on_a_tool.step(json!({
        "trajectoryId": "root", "stepIndex": 1, "state": "STATE_DONE",
        "source": "SOURCE_MODEL", "target": "TARGET_ENVIRONMENT"
    }));
    on_a_tool.main("STATE_FULLY_IDLE");
    let mut on_a_budget = Session::at_work();
    on_a_budget.update(json!({
        "trajectoryId": "root", "state": "STATE_FULLY_IDLE",
        "stopReason": "STOP_REASON_QUOTA_EXHAUSTED"
    }));
    let mut stopped = Session::at_work();
    stopped.cancel(1);
    stopped.main("STATE_FULLY_IDLE");
    for session in [on_a_tool, on_a_budget, stopped] {
        assert_eq!(session.response(1).text(), "");
        assert!(session.over.is_empty());
    }
}

#[test]
fn test_a_turn_its_stop_hook_has_go_on_has_not_answered_yet() {
    // A message echoed before the model goes on shares the reply to come,
    // and a halt cancels the turn.
    let going_on = || {
        let mut session = Session::at_work();
        session.answer(1, "first");
        session.segments.note(Some(1), Note::GoesOn, session.now);
        session
    };
    let mut session = going_on();
    session.wake(3, "root/task-2", "done");
    assert!(session.end(1).is_none());
    session.answer(4, "second");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "second");

    let mut halted = going_on();
    halted.chat(2);
    halted.segments.halt(9, halted.now);
    halted.main("STATE_FULLY_IDLE");
    assert!(halted.response(1).was_cancelled());
}
