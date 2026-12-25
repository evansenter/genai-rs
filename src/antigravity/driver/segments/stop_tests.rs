//! What a stopped turn leaves behind: its message, its requests, its
//! subagents, and the turns its halt stops with it.

use super::*;

impl Session {
    fn call(&mut self, trajectory: Option<&str>) {
        self.receive(OutputPayload::ToolCall(ToolCall {
            trajectory_id: trajectory.map(str::to_owned),
            ..Default::default()
        }));
    }

    /// Whether a tool call on `trajectory` is refused.
    fn refuses(&mut self, trajectory: Option<&str>) -> bool {
        self.call(trajectory);
        self.asked.last().expect("it is answered").1
    }

    /// Chat 1 waits for its subagent `sub`, which still works.
    fn delegating() -> Self {
        let mut session = Self::at_work();
        session.sub("sub", "STATE_RUNNING");
        session.answer(1, "interim");
        session.main("STATE_WAITING_FOR_SUBAGENTS");
        session
    }
}

// =============================================================================
// The message on its way
// =============================================================================

#[test]
fn test_a_halt_ends_the_message_on_its_way_as_cancelled() {
    // The order harness 0.1.24 gives: the halt overtakes the echo of chat
    // 2's message, and the run ends without an answer to it.
    let mut session = Session::delegating();
    session.chat(2);
    session.cancel(1);
    assert!(session.response(2).was_cancelled());
    assert_eq!(session.aborted, [1, 2]);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    session.chat(3);
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(1).was_cancelled());
    assert_eq!(session.halts, [1]);
    assert_eq!(
        session.sent,
        [Sender::Turn(1), Sender::Turn(2), Sender::Turn(3)],
        "nothing is sent again"
    );
    session.main("STATE_RUNNING");
    session.user_echo(3);
    session.answer(4, "three");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(3).text(), "three");
}

#[test]
fn test_a_halted_message_that_runs_after_all_is_halted_at_its_echo() {
    let mut session = Session::delegating();
    session.chat(2);
    session.cancel(1);
    session.main("STATE_FULLY_IDLE");
    session.chat(3);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    assert_eq!(session.halts, [1, 2]);
    assert!(session.refuses(Some("root")));
    assert_eq!(session.sent.len(), 2, "chat 3 waits for the end of that");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent.len(), 3);
    assert_eq!(session.ends.len(), 2);
}

#[test]
fn test_a_stopped_message_is_owed_its_echo_until_the_session_ends() {
    // Going on without the echo would give chat 2 the reply to chat 1.
    let mut session = Session::new(Some("root"), "");
    session.chat(1);
    session.cancel(1);
    session.chat(2);
    session.pass(SETTLE_TIMEOUT * 2);
    assert_eq!(session.sent, [Sender::Turn(1)]);
    assert_eq!(session.given_up, None);
    // A run under way takes the message up at its next model call.
    session.main("STATE_RUNNING");
    session.pass(GIVE_UP_TIMEOUT);
    assert_eq!(session.given_up, None);
    session.main("STATE_WAITING_FOR_TASKS");
    session.pass(GIVE_UP_TIMEOUT);
    assert_eq!(session.given_up, Some(ECHO_LOST));
    assert_eq!(session.sent, [Sender::Turn(1)]);
}

#[test]
fn test_the_wait_for_an_echo_begins_once_the_message_is_written() {
    let mut session = Session::new(Some("root"), "");
    session.slow_socket = true;
    session.chat(1);
    let awaiting = session.segments.awaiting.as_ref().expect("on its way");
    awaiting
        .handed
        .store(true, std::sync::atomic::Ordering::Release);
    session.cancel(1);
    assert!(session.withdrawn.is_empty(), "part of it is in the socket");
    session.pass(GIVE_UP_TIMEOUT * 2);
    assert_eq!(session.given_up, None);
    session.segments.written(Sender::Turn(1), session.now);
    session.pass(GIVE_UP_TIMEOUT);
    assert_eq!(session.given_up, Some(ECHO_LOST));
}

#[test]
fn test_a_message_not_in_the_socket_yet_is_withdrawn() {
    for by_halt in [false, true] {
        let mut session = Session::delegating();
        session.slow_socket = true;
        session.chat(2);
        assert_eq!(session.sent.last(), Some(&Sender::Turn(2)));
        session.cancel(if by_halt { 1 } else { 2 });
        assert_eq!(session.withdrawn, [Sender::Turn(2)]);
        assert!(session.response(2).was_cancelled());
        assert_eq!(session.halts.len(), usize::from(by_halt));
        assert!(
            session.segments.awaiting.is_none(),
            "it has no echo to come"
        );
    }
}

#[test]
fn test_a_triggers_message_is_owed_its_echo_too() {
    for echoed in [true, false] {
        let mut session = Session::delegating();
        session.segments.trigger(7, "ping".to_string());
        session.drain();
        session.cancel(1);
        session.chat(2);
        session.main("STATE_FULLY_IDLE");
        session.pass(GIVE_UP_TIMEOUT);
        assert_eq!(session.sent, [Sender::Turn(1), Sender::Trigger(7)]);
        if echoed {
            session.main("STATE_RUNNING");
            session.wake(2, "automated_trigger", "ping");
            session.answer(3, "pong");
            session.main("STATE_FULLY_IDLE");
            assert_eq!(session.response(100).text(), "pong");
            assert!(!session.response(100).was_cancelled());
            assert_eq!(session.sent.last(), Some(&Sender::Turn(2)));
        } else {
            session.pass(session.segments.trigger_patience);
            assert_eq!(session.given_up, Some(ECHO_LOST));
        }
    }
}

#[test]
fn test_a_triggers_message_a_halt_stopped_ends_cancelled() {
    // Chat 1's run ended as the halt was on its way, and the halt stops the
    // trigger's instead. An empty success otherwise.
    let mut session = Session::delegating();
    session.segments.trigger(7, "ping".to_string());
    session.drain();
    session.cancel(1);
    session.main("STATE_FULLY_IDLE");
    session.main("STATE_RUNNING");
    session.wake(2, "automated_trigger", "ping");
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(100).was_cancelled());

    // One sent after the halt was read ends as it does.
    session.segments.trigger(8, "ping".to_string());
    session.drain();
    session.main("STATE_RUNNING");
    session.wake(3, "automated_trigger", "ping");
    session.main("STATE_FULLY_IDLE");
    assert!(!session.response(101).was_cancelled());
}

#[test]
fn test_the_end_of_a_denied_message_is_not_the_halts() {
    // The halt went out as the pre-turn hook held chat 2's message. That
    // message's run ends first, and the halt's answer is still to come.
    let mut session = Session::at_work();
    session.main("STATE_WAITING_FOR_TASKS");
    session.chat(2);
    session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
        pre_turn_args: Some(PreTurnArgs::default()),
        ..Default::default()
    })));
    session.cancel(1);
    assert!(session.response(2).was_cancelled());
    session.chat(3);
    session.update(json!({
        "trajectoryId": "root", "state": "STATE_FULLY_IDLE", "error": REFUSED
    }));
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent.last(), Some(&Sender::Turn(3)));
}

#[test]
fn test_a_subagents_hook_is_known_before_the_main_trajectory_is() {
    let mut session = Session::new(None, "");
    session.chat(1);
    session.sub("sub", "STATE_RUNNING");
    session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
        pre_turn_args: Some(PreTurnArgs {
            trajectory_id: Some("sub".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    })));
    assert_eq!(session.asked, [(None, false)], "it is not the chat's");
}

// =============================================================================
// The other turns a halt stops
// =============================================================================

#[test]
fn test_a_halt_stops_the_other_turns_work_too() {
    let mut session = Session::delegating();
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    assert!(!session.refuses(Some("sub")));
    session.cancel(2);
    assert_eq!(session.aborted, [2, 1]);
    assert!(session.refuses(Some("sub")));
    assert!(session.refuses(Some("root")));
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(1).was_cancelled());
    assert!(
        session.refuses(Some("sub")),
        "the turn is gone, not its end"
    );
}

#[test]
fn test_nothing_is_run_while_a_halt_is_out() {
    // `sub` outlived the turn it worked for, which ended well.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "done");
    session.main("STATE_FULLY_IDLE");
    assert!(!session.response(1).was_cancelled());
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    assert!(!session.refuses(Some("sub")));
    session.cancel(2);
    assert!(session.refuses(Some("sub")), "the halt stops it too");
}

#[test]
fn test_a_wake_during_a_halt_is_cut_short() {
    let mut session = Session::at_work();
    session.cancel(1);
    session.wake(1, "root/task-1", "done");
    assert!(session.refuses(Some("root")));
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(100).was_cancelled());
    assert_eq!(session.halts, [1]);
}

#[test]
fn test_a_stopped_messages_echo_cuts_the_agents_own_turn_short() {
    // The agent woke as the message went out, and takes it up in that run.
    let mut session = Session::new(Some("root"), "");
    session.chat(1);
    session.main("STATE_RUNNING");
    session.wake(0, "automated_trigger", "ping");
    session.cancel(1);
    session.user_echo(1);
    assert_eq!(session.halts, [1]);
    session.main("STATE_FULLY_IDLE");
    let own = session.response(100);
    assert!(own.was_cancelled(), "an empty success otherwise");
    assert!(own.shared_with().is_empty());
}

#[test]
fn test_a_run_the_harness_cancels_stops_its_turns_work() {
    let mut session = Session::delegating();
    session.main("STATE_CANCELLED");
    assert_eq!(session.failure(1).0, TurnFailure::Cancelled);
    assert_eq!(session.aborted, [1]);
    assert!(session.refuses(Some("sub")));
}

// =============================================================================
// Late requests
// =============================================================================

#[test]
fn test_a_run_that_ignores_its_halt_is_refused_until_it_ends() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.cancel(1);
    session.pass(SETTLE_TIMEOUT);
    assert!(session.response(1).was_cancelled());
    for trajectory in [Some("root"), Some("sub"), Some("unannounced"), None] {
        assert!(session.refuses(trajectory), "{trajectory:?}");
    }
    // A subagent it starts now is the old run's as well.
    session.sub("late", "STATE_RUNNING");
    assert!(session.refuses(Some("late")));
    // So is a step of its own that waits for an answer.
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 1, "state": "STATE_WAITING_FOR_USER",
        "toolConfirmationRequest": {}
    }));
    assert_eq!(session.asked.last(), Some(&(Some(1), true)));

    session.main("STATE_FULLY_IDLE");
    assert!(!session.refuses(Some("root")));
    assert!(
        session.refuses(Some("sub")),
        "that one is never let back in"
    );
}

#[test]
fn test_a_new_turn_does_not_let_the_old_runs_requests_back_in() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.cancel(1);
    session.chat(2);
    session.main("STATE_FULLY_IDLE");
    session.main("STATE_RUNNING");
    session.user_echo(5);
    assert!(!session.refuses(Some("root")), "the new turn's own");
    assert!(!session.refuses(None));
    assert!(session.refuses(Some("sub")));
    session.update(json!({
        "trajectoryId": "nested", "parentTrajectoryId": "sub", "depth": 2,
        "state": "STATE_RUNNING"
    }));
    assert!(session.refuses(Some("nested")));
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 4, "state": "STATE_WAITING_FOR_USER",
        "toolConfirmationRequest": {}
    }));
    assert_eq!(session.asked.last(), Some(&(Some(1), true)));

    // The new turn's subagents work for it, an old one it takes on included.
    session.sub("new", "STATE_RUNNING");
    assert!(!session.refuses(Some("new")));
    session.sub("sub", "STATE_FULLY_IDLE");
    assert!(session.refuses(Some("sub")));
    session.sub("sub", "STATE_RUNNING");
    assert!(!session.refuses(Some("sub")));
}

#[test]
fn test_a_stopped_subagent_that_went_idle_is_still_refused() {
    let mut session = Session::delegating();
    session.cancel(1);
    session.sub("sub", "STATE_FULLY_IDLE");
    session.main("STATE_FULLY_IDLE");
    assert!(session.refuses(Some("sub")));
}

#[test]
fn test_a_late_step_from_before_every_known_turn_is_the_stopped_runs() {
    // A resumed conversation, whose steps do not start at 0.
    let mut session = Session::new(Some("root"), "");
    session.chat(1);
    session.main("STATE_RUNNING");
    session.user_echo(5);
    session.cancel(1);
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 3, "state": "STATE_WAITING_FOR_USER",
        "toolConfirmationRequest": {}
    }));
    assert_eq!(session.asked, [(Some(1), true)]);
}

// =============================================================================
// Late reports
// =============================================================================

#[test]
fn test_a_stopped_turns_report_leaves_the_next_message_alone() {
    // The harness keeps the report through the halt, and the next run hears
    // it ahead of the message that started it (0.1.24).
    for by_trigger in [false, true] {
        let mut session = Session::at_work();
        session.sub("sub", "STATE_RUNNING");
        session.sub("sub", "STATE_FULLY_IDLE");
        session.cancel(1);
        session.main("STATE_FULLY_IDLE");
        if by_trigger {
            session.segments.trigger(7, "ping".to_string());
            session.drain();
        } else {
            session.chat(2);
        }
        session.main("STATE_RUNNING");
        session.wake(2, "system", "Subagent sub has gone idle.");
        assert!(session.refuses(Some("root")), "the stopped turn's");
        let next = if by_trigger {
            session.wake(3, "automated_trigger", "ping");
            100
        } else {
            session.user_echo(3);
            2
        };
        assert!(!session.refuses(Some("root")));
        session.answer(4, "two");
        session.main("STATE_FULLY_IDLE");
        assert_eq!(session.halts, [1], "the caller's cancel");
        assert_eq!(session.response(next).text(), "two");
        assert!(!session.response(next).was_cancelled());
        assert!(session.response(next).shared_with().is_empty());
    }
}

#[test]
fn test_a_stopped_turns_subagent_cannot_wake_the_agent_again() {
    let mut session = Session::delegating();
    session.cancel(1);
    session.main("STATE_FULLY_IDLE");
    session.main("STATE_RUNNING");
    session.wake(2, "sub", "a report");
    assert_eq!(session.halts, [1], "a message may follow in the same run");
    assert!(session.refuses(Some("root")));
    // None did: the model goes on with the stopped turn.
    session.answer(3, "more of one");
    assert_eq!(session.halts, [1, 1]);
    assert!(session.background.is_empty());
    session.main("STATE_FULLY_IDLE");
    assert!(session.segments.is_quiet());
}
