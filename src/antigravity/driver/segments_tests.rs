//! Segmentation, on two kinds of input: sessions captured from harness
//! 0.1.24 (`tests/fixtures/antigravity/`), and messages built here for what
//! no capture shows.

use super::*;
use crate::antigravity::protocol::{CallHookRequest, PreTurnArgs, StopReason, ToolCall};
use crate::antigravity::protocol::{OutputEvent, OutputPayload, StepUpdate, TrajectoryStateUpdate};
use crate::antigravity::usage::UsageLedger;
use serde_json::{Value, json};

// Captured 2026-12-25 from localharness 0.1.24 against a scripted model,
// with ids and paths replaced.
const BACKGROUND_COMMAND: &str = include_str!("../../../tests/fixtures/antigravity/bg_chat.jsonl");
const SUBAGENT: &str = include_str!("../../../tests/fixtures/antigravity/sub_chat.jsonl");
const BURST: &str = include_str!("../../../tests/fixtures/antigravity/burst.jsonl");
const DAEMON: &str = include_str!("../../../tests/fixtures/antigravity/daemon_cmd.jsonl");
const DENIED_IN_TRIGGER: &str =
    include_str!("../../../tests/fixtures/antigravity/deny_chat_in_trigger.jsonl");
const TIMER: &str = include_str!("../../../tests/fixtures/antigravity/sched_hooks.jsonl");
const HALTED_AT_REST: &str = include_str!("../../../tests/fixtures/antigravity/halt_bg.jsonl");
const HALTED_WHEN_IDLE: &str =
    include_str!("../../../tests/fixtures/antigravity/halt_daemon.jsonl");

/// The conversation id in the captures.
const MAIN: &str = "c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0";
/// The subagent's trajectory in [`SUBAGENT`].
const SUB: &str = "5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b";

fn task_2() -> TurnOrigin {
    TurnOrigin::Task {
        id: format!("{MAIN}/task-2"),
    }
}

/// A session under test, and what came out of it.
struct Session {
    segments: Segments,
    usage: UsageLedger,
    now: Instant,
    frames: VecDeque<OutputEvent>,
    ends: Vec<(TurnId, Result<ChatResponse, AntigravityError>)>,
    background: Vec<(TurnId, TurnOrigin)>,
    events: Vec<(TurnId, AgentEvent)>,
    sent: Vec<Sender>,
    withdrawn: Vec<Sender>,
    /// Leaves each input's write pending, with nothing in the socket.
    slow_socket: bool,
    given_up: Option<&'static str>,
    halts: Vec<TurnId>,
    aborted: Vec<TurnId>,
    /// Each request's turn, and whether it was refused.
    asked: Vec<(Option<TurnId>, bool)>,
    over: Vec<TurnFailure>,
}

impl Session {
    fn new(main: Option<&str>, capture: &str) -> Self {
        Self {
            segments: Segments::new(
                main.map(str::to_owned),
                Arc::new(AtomicU64::new(100)),
                Some(Duration::from_secs(300)),
            ),
            usage: UsageLedger::default(),
            now: Instant::now(),
            frames: capture
                .lines()
                .map(|line| serde_json::from_str(line).expect("a captured message"))
                .collect(),
            ends: Vec::new(),
            background: Vec::new(),
            events: Vec::new(),
            sent: Vec::new(),
            withdrawn: Vec::new(),
            slow_socket: false,
            given_up: None,
            halts: Vec::new(),
            aborted: Vec::new(),
            asked: Vec::new(),
            over: Vec::new(),
        }
    }

    fn captured(capture: &str) -> Self {
        Self::new(Some(MAIN), capture)
    }

    /// A session whose main trajectory is `root`, with turn 1 at work.
    fn at_work() -> Self {
        let mut session = Self::new(Some("root"), "");
        session.chat(1);
        session.main("STATE_RUNNING");
        session.step(json!({
            "trajectoryId": "root", "state": "STATE_DONE", "source": "SOURCE_USER",
            "target": "TARGET_MODEL", "text": "hello"
        }));
        session
    }

    /// Chat 1 waits for its subagent `sub`, which still works.
    fn delegating() -> Self {
        let mut session = Self::at_work();
        session.sub("sub", "STATE_RUNNING");
        session.answer(1, "interim");
        session.main("STATE_WAITING_FOR_SUBAGENTS");
        session
    }

    fn drain(&mut self) {
        for effect in self.segments.take_effects() {
            match effect {
                Effect::Event(id, event) => self.events.push((id, event)),
                Effect::Reply { turn, response, .. } => self.ends.push((turn, Ok(response))),
                Effect::End(id, outcome) => self.ends.push((id, outcome)),
                Effect::Background(id, origin) => self.background.push((id, origin)),
                Effect::Withdraw(sender) => self.withdrawn.push(sender),
                Effect::Halt(id) => self.halts.push(id),
                Effect::AbortWork(id) => self.aborted.push(id),
                Effect::Answer { turn, refused, .. } => {
                    self.asked.push((turn, refused.is_some()));
                }
                Effect::SessionOver(kind) => self.over.push(kind),
                Effect::GiveUp(why) => self.given_up = Some(why),
            }
        }
        // As the driver does, with a socket that takes each message at once.
        if self.over.is_empty()
            && let Some(input) = self.segments.next_input(self.now)
        {
            self.sent.push(input.sender);
            if !self.slow_socket {
                input
                    .handed
                    .store(true, std::sync::atomic::Ordering::Release);
                self.segments.written(input.sender, self.now);
            }
        }
    }

    fn chat(&mut self, id: TurnId) {
        let input = InputEvent::AutomatedTrigger(String::new());
        self.segments.start(id, input, None);
        self.drain();
    }

    fn cancel(&mut self, id: TurnId) {
        self.segments.cancel(id, self.now);
        self.drain();
    }

    fn pass(&mut self, time: Duration) {
        self.now += time;
        self.segments.tick(self.now);
        self.drain();
    }

    fn receive(&mut self, payload: OutputPayload) {
        self.segments.receive(payload, self.now);
        self.drain();
    }

    /// Plays the capture's next message.
    fn play_one(&mut self) {
        let event = self.frames.pop_front().expect("a captured message left");
        if let Some(growth) = self.usage.record(&event) {
            self.segments.usage(growth);
        }
        if let Some(payload) = event.payload {
            self.receive(payload);
        }
    }

    /// Plays the capture up to and including the main trajectory's next
    /// `state`.
    fn play_to(&mut self, state: &TrajectoryState) {
        loop {
            let reached = matches!(
                &self.frames.front().expect("the state is in the capture").payload,
                Some(OutputPayload::TrajectoryStateUpdate(update))
                    if update.state.as_ref() == Some(state)
                        && update.parent_trajectory_id.is_none()
            );
            self.play_one();
            if reached {
                return;
            }
        }
    }

    /// Plays the capture up to and including the main step at `index`.
    fn play_to_step(&mut self, index: u32) {
        loop {
            let reached = matches!(
                &self.frames.front().expect("the step is in the capture").payload,
                Some(OutputPayload::StepUpdate(step))
                    if step.step_index == Some(index) && step.parent_trajectory_id.is_none()
            );
            self.play_one();
            if reached {
                return;
            }
        }
    }

    fn play_all(&mut self) {
        while !self.frames.is_empty() {
            self.play_one();
        }
    }

    fn step(&mut self, step: Value) {
        let step: StepUpdate = serde_json::from_value(step).expect("a step");
        self.receive(OutputPayload::StepUpdate(Box::new(step)));
    }

    fn update(&mut self, update: Value) {
        let update: TrajectoryStateUpdate = serde_json::from_value(update).expect("an update");
        self.receive(OutputPayload::TrajectoryStateUpdate(update));
    }

    fn main(&mut self, state: &str) {
        self.update(json!({"trajectoryId": "root", "state": state}));
    }

    fn sub(&mut self, id: &str, state: &str) {
        self.update(json!({
            "trajectoryId": id, "parentTrajectoryId": "root", "depth": 1, "state": state
        }));
    }

    fn answer(&mut self, index: u32, text: &str) {
        self.step(json!({
            "trajectoryId": "root", "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_MODEL", "target": "TARGET_USER", "text": text
        }));
    }

    fn wake(&mut self, index: u32, sender: &str, content: &str) {
        self.step(json!({
            "trajectoryId": "root", "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_SYSTEM", "target": "TARGET_MODEL",
            "text": format!("[Message] timestamp=t sender={sender} priority=p content={content}")
        }));
    }

    fn user_echo(&mut self, index: u32) {
        self.step(json!({
            "trajectoryId": "root", "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_USER", "target": "TARGET_MODEL", "text": "again"
        }));
    }

    /// The response of the turn, which must have ended with one.
    fn response(&self, id: TurnId) -> &ChatResponse {
        match self.end(id) {
            Some(Ok(response)) => response,
            other => panic!("turn {id} has no response: {other:?}"),
        }
    }

    fn failure(&self, id: TurnId) -> (TurnFailure, &str) {
        match self.end(id) {
            Some(Err(AntigravityError::Turn { kind, message })) => (*kind, message),
            other => panic!("turn {id} did not fail: {other:?}"),
        }
    }

    /// The turn's outcome, which it has at most once.
    fn end(&self, id: TurnId) -> Option<&Result<ChatResponse, AntigravityError>> {
        let mut ends = self.ends.iter().filter(|(ended, _)| *ended == id);
        let end = ends.next();
        assert!(ends.next().is_none(), "turn {id} ended twice");
        end.map(|(_, outcome)| outcome)
    }
}

// =============================================================================
// Captured sessions
// =============================================================================

#[test]
fn test_a_wake_during_a_chat_gets_a_turn_of_its_own() {
    // The background command of chat 1 ends while chat 2 is answered, and
    // its wake follows chat 2's reply with no idle between them.
    let mut session = Session::captured(BACKGROUND_COMMAND);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForTasks);
    let first = session.response(1);
    assert!(first.text().starts_with("R1-a"), "{}", first.text());
    assert!(first.has_pending_tasks());

    session.chat(2);
    session.play_all();
    let second = session.response(2);
    assert!(second.text().starts_with("R2-a"), "{}", second.text());
    assert!(second.shared_with().is_empty());
    assert!(second.has_pending_tasks(), "the command ended after it");

    assert_eq!(session.background, [(100, task_2())]);
    let woken = session.response(100);
    assert!(woken.text().starts_with("R3-a"), "{}", woken.text());
}

#[test]
fn test_a_late_update_of_an_older_step_stays_out_of_the_turn_at_work() {
    // Step 1, chat 1's background command, finishes while chat 2 runs.
    let mut session = Session::captured(BACKGROUND_COMMAND);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForTasks);
    session.chat(2);
    session.play_all();
    let actions: Vec<TurnId> = session
        .events
        .iter()
        .filter(|(_, event)| matches!(event, AgentEvent::ToolAction { .. }))
        .map(|(id, _)| *id)
        .collect();
    assert!(
        actions.iter().all(|id| *id == 1),
        "the command is chat 1's: {actions:?}"
    );
    assert!(session.events.iter().any(|(id, _)| *id == 2));
}

#[test]
fn test_a_wake_sharing_a_reply_leaves_it_to_the_chat() {
    // Everything that arrived during reply 0 goes into the next model call:
    // two triggers, two messages, a trigger. (Several at once is what this
    // client no longer sends; the harness may still batch its own wakes so.)
    let mut session = Session::captured(BURST);
    session.chat(1);
    session.play_to_step(2);
    assert_eq!(session.response(1).text(), "R0");
    session.chat(2);
    // The queue holds chat 2 back while the run goes on, so put it where a
    // race would have it: sent, just as the triggers woke the agent.
    assert!(session.sent.len() == 1);
    session.segments.queue.clear();
    session.segments.awaiting = Some(Awaiting {
        sender: Sender::Turn(2),
        handed: Arc::new(AtomicBool::new(true)),
        written: true,
        give_up: None,
        at_hook: false,
        halted: false,
    });
    session.play_all();

    // The first trigger opened a turn and took the second in; chat 2 took
    // the reply over from it, and took the third in.
    assert_eq!(session.background, [(100, TurnOrigin::Trigger)]);
    let trigger = session.response(100);
    assert_eq!(trigger.text(), "");
    assert_eq!(
        trigger.shared_with(),
        [TurnOrigin::Trigger, TurnOrigin::User]
    );
    let chat = session.response(2);
    assert_eq!(chat.text(), "R1");
    assert_eq!(
        chat.shared_with(),
        [TurnOrigin::Trigger, TurnOrigin::Trigger]
    );
}

#[test]
fn test_a_subagents_message_stays_in_the_turn_that_delegated() {
    // A subagent that calls `send_message` wakes the agent under its own id
    // (seen live 2026-12-25, harness 0.1.24), not `system`.
    let mut session = Session::at_work();
    session.receive(OutputPayload::TrajectoryStateUpdate(
        serde_json::from_value(json!({
            "trajectoryId": "sub", "parentTrajectoryId": "root", "depth": 1,
            "state": "STATE_RUNNING"
        }))
        .unwrap(),
    ));
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 1, "state": "STATE_DONE",
        "source": "SOURCE_MODEL", "target": "TARGET_USER", "text": "delegated"
    }));
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 2, "state": "STATE_DONE",
        "source": "SOURCE_SYSTEM", "target": "TARGET_MODEL",
        "text": "[Message] timestamp=2026-12-25T14:25:07Z sender=sub \
                 priority=MESSAGE_PRIORITY_HIGH content=a report"
    }));
    assert!(session.background.is_empty(), "{:?}", session.background);
    assert!(session.end(1).is_none(), "its answer is still to come");
    session.receive(OutputPayload::TrajectoryStateUpdate(
        serde_json::from_value(json!({
            "trajectoryId": "sub", "parentTrajectoryId": "root", "depth": 1,
            "state": "STATE_FULLY_IDLE"
        }))
        .unwrap(),
    ));
    session.step(json!({
        "trajectoryId": "root", "stepIndex": 3, "state": "STATE_DONE",
        "source": "SOURCE_MODEL", "target": "TARGET_USER", "text": "answer"
    }));
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "answer");
}

#[test]
fn test_a_subagents_wake_stays_in_the_turn_that_delegated() {
    // Chat 1 delegates and answers P1 while the subagent works; chat 2 is
    // asked and answered (P3) meanwhile; then the subagent reports, and P4
    // is chat 1's answer.
    let mut session = Session::captured(SUBAGENT);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForSubagents);
    assert!(session.end(1).is_none(), "the subagent still works for it");

    session.chat(2);
    session.play_to(&TrajectoryState::WaitingForSubagents);
    assert_eq!(session.response(2).text(), "P3");
    assert!(!session.response(2).has_pending_tasks());
    assert!(session.end(1).is_none());

    session.play_all();
    assert_eq!(session.response(1).text(), "P4");
    assert!(session.background.is_empty(), "{:?}", session.background);

    // The subagent's life is told in the turn it worked for, and its events
    // say whose they are.
    let states: Vec<&TrajectoryState> = session
        .events
        .iter()
        .filter_map(|(id, event)| match event {
            AgentEvent::SubagentState {
                id: sub,
                parent_id,
                depth,
                state,
            } => {
                assert_eq!((*id, sub.as_str()), (1, SUB));
                assert_eq!((parent_id.as_deref(), *depth), (Some(MAIN), Some(1)));
                Some(state)
            }
            _ => None,
        })
        .collect();
    assert_eq!(states, [&TrajectoryState::Running, &TrajectoryState::Idle]);
    let texts = |turn: TurnId, sub: bool| -> String {
        session
            .events
            .iter()
            .filter_map(|(id, event)| match event {
                AgentEvent::TextDelta { text, trajectory }
                    if *id == turn && trajectory.is_subagent == Some(sub) =>
                {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(texts(1, false), "P1P4");
    assert_eq!(texts(1, true), "sub-a sub-b");
    assert_eq!(texts(2, false), "P3");
    assert_eq!(texts(2, true), "");
}

#[test]
fn test_a_daemons_wake_is_not_the_next_chats_reply() {
    // The chat ends at idle; the daemon's end starts a run of its own.
    let mut session = Session::captured(DAEMON);
    session.chat(1);
    session.play_to(&TrajectoryState::Idle);
    assert_eq!(session.response(1).text(), "R1");
    assert!(!session.response(1).has_pending_tasks());

    // Chat 2's message is out when the run starts, and has no echo yet when
    // that run ends.
    session.chat(2);
    session.play_all();
    assert_eq!(session.background, [(100, task_2())]);
    assert_eq!(session.response(100).text(), "R2");
    assert!(
        session.end(2).is_none(),
        "an idle before the chat's echo is not its end"
    );
    session.user_echo_of(MAIN, 5);
    session.step(json!({
        "trajectoryId": MAIN, "stepIndex": 6, "state": "STATE_DONE",
        "source": "SOURCE_MODEL", "target": "TARGET_USER", "text": "R3"
    }));
    session.update(json!({"trajectoryId": MAIN, "state": "STATE_FULLY_IDLE"}));
    assert_eq!(session.response(2).text(), "R3");
}

impl Session {
    fn user_echo_of(&mut self, trajectory: &str, index: u32) {
        self.step(json!({
            "trajectoryId": trajectory, "stepIndex": index, "state": "STATE_DONE",
            "source": "SOURCE_USER", "target": "TARGET_MODEL", "text": "again"
        }));
    }
}

#[test]
fn test_a_timer_opens_a_background_turn_that_gets_the_runs_end_hooks() {
    // The pre-turn hook asks about the chat before its echo; the stop and
    // post-turn hooks fire once, at the end of the timer's turn.
    let mut session = Session::captured(TIMER);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForTasks);
    assert_eq!(session.asked, [(Some(1), false)]);
    assert!(session.response(1).has_pending_tasks());
    session.play_all();
    assert_eq!(session.background, [(100, task_2())]);
    assert_eq!(session.response(100).text(), "R2");
    assert_eq!(
        session.asked[1..],
        [(Some(100), false), (Some(100), false)],
        "the timer's turn answers the stop and post-turn hooks"
    );
}

#[test]
fn test_a_denial_during_a_background_turn_fails_the_chat_alone() {
    // The trigger's run is under way when the harness gets to the message,
    // so a denial of it is followed by nothing.
    let mut session = Session::captured(DENIED_IN_TRIGGER);
    session.chat(1);
    session.play_to_step(0);
    assert_eq!(session.background, [(100, TurnOrigin::Trigger)]);
    session.play_one();
    assert_eq!(session.asked, [(Some(1), false)]);
    session.segments.note(
        Some(1),
        Note::PreTurn {
            denied: Some("no-8841".to_string()),
        },
        session.now,
    );
    session.drain();
    assert_eq!(session.failure(1), (TurnFailure::Denied, "no-8841"));

    session.play_all();
    let trigger = session.response(100);
    assert!(trigger.text().starts_with("R0-a"), "{}", trigger.text());
    assert!(session.over.is_empty() && session.halts.is_empty());
    session.chat(2);
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
}

#[test]
fn test_a_halt_of_a_run_at_rest_waits_for_its_idle() {
    // Halted while a background command was pending: the command's step is
    // updated, then the run ends.
    let mut session = Session::captured(HALTED_AT_REST);
    session.chat(1);
    session.play_to_step(1);
    session.cancel(1);
    assert_eq!(
        (session.halts.as_slice(), session.aborted.as_slice()),
        (&[1][..], &[1][..])
    );
    assert!(session.end(1).is_none(), "it ends once the harness stopped");
    session.chat(2);
    session.play_to(&TrajectoryState::WaitingForTasks);
    assert_eq!(
        session.sent,
        [Sender::Turn(1)],
        "a message right after a halt can end the session"
    );
    session.play_all();
    let cancelled = session.response(1);
    assert!(cancelled.was_cancelled());
    assert_eq!(cancelled.text(), "R1", "it keeps what it had");
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
}

#[test]
fn test_a_cancel_after_the_turn_does_nothing() {
    let mut session = Session::captured(HALTED_WHEN_IDLE);
    session.chat(1);
    session.play_to(&TrajectoryState::Idle);
    assert!(!session.response(1).was_cancelled());
    session.cancel(1);
    session.play_all();
    assert!(session.halts.is_empty());
    assert_eq!(session.ends.len(), 1);
    assert!(session.segments.is_quiet());
}

// =============================================================================
// Cancelling
// =============================================================================

#[test]
fn test_a_cancel_before_the_send_drops_the_message() {
    let mut session = Session::at_work();
    session.chat(2);
    session.cancel(2);
    assert!(session.response(2).was_cancelled());
    session.answer(1, "done");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "done");
    assert_eq!(session.sent, [Sender::Turn(1)], "it was never sent");
    assert!(session.halts.is_empty());
}

#[test]
fn test_a_cancel_between_the_send_and_the_echo_halts_at_the_echo() {
    let mut session = Session::new(Some("root"), "");
    session.chat(1);
    session.cancel(1);
    assert!(session.response(1).was_cancelled(), "nothing to wait for");
    assert!(session.halts.is_empty(), "the harness has not started");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(0);
    assert_eq!(session.halts, [1]);
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
    assert_eq!(session.ends.len(), 1);
}

#[test]
fn test_a_cancel_while_the_pre_turn_hook_decides_refuses_the_message() {
    let mut session = Session::captured(TIMER);
    session.chat(1);
    session.play_one();
    session.cancel(1);
    assert!(session.response(1).was_cancelled());
    // The hook's answer is refused with the turn's other work.
    assert_eq!(session.asked, [(Some(1), false)]);
    assert_eq!(session.aborted, [1]);
    // The harness ends the refused run with the reason.
    session.chat(2);
    assert_eq!(session.sent.len(), 1);
    session.update(json!({
        "trajectoryId": MAIN, "state": "STATE_CANCELLED", "error": REFUSED
    }));
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
    assert!(session.over.is_empty());
}

#[test]
fn test_a_cancel_during_a_tool_stops_it_and_refuses_the_rest() {
    let mut session = Session::at_work();
    let call = || {
        OutputPayload::ToolCall(ToolCall {
            trajectory_id: Some("root".to_string()),
            ..Default::default()
        })
    };
    session.receive(call());
    session.cancel(1);
    assert_eq!(
        (session.halts.as_slice(), session.aborted.as_slice()),
        (&[1][..], &[1][..])
    );
    session.receive(call());
    session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
        pre_tool_args: Some(Default::default()),
        ..Default::default()
    })));
    assert_eq!(
        session.asked,
        [(Some(1), false), (Some(1), true), (Some(1), true)]
    );
    session.cancel(1);
    assert_eq!(session.halts, [1], "one halt does");
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(1).was_cancelled());
}

#[test]
fn test_a_slow_halt_frees_its_caller_and_holds_the_next_message() {
    let mut session = Session::at_work();
    session.answer(1, "so far");
    session.main("STATE_RUNNING");
    session.cancel(1);
    session.chat(2);
    assert_eq!(
        session.segments.next_deadline(),
        Some(session.now + SETTLE_TIMEOUT)
    );
    session.pass(SETTLE_TIMEOUT);
    assert!(session.response(1).was_cancelled());
    assert_eq!(session.response(1).text(), "so far");
    assert_eq!(
        session.sent,
        [Sender::Turn(1)],
        "a message into a halted run ends the session"
    );
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
    session.pass(GIVE_UP_TIMEOUT);
    assert_eq!(session.given_up, None);
}

#[test]
fn test_a_halt_the_harness_ignores_ends_the_session() {
    let mut session = Session::at_work();
    session.cancel(1);
    session.chat(2);
    session.pass(SETTLE_TIMEOUT);
    session.pass(GIVE_UP_TIMEOUT - Duration::from_millis(1));
    assert_eq!(session.given_up, None);
    session.pass(Duration::from_millis(1));
    assert_eq!(session.given_up, Some(HALT_LOST));
    assert_eq!(session.sent, [Sender::Turn(1)]);
}

#[test]
fn test_a_halt_cuts_the_other_turns_short_too() {
    // Chat 1 waits for its subagent while chat 2 runs; the halt that stops
    // chat 2 is session-wide.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    session.cancel(2);
    session.main("STATE_FULLY_IDLE");
    assert!(session.response(2).was_cancelled());
    assert!(session.response(1).was_cancelled());
    assert_eq!(session.response(1).text(), "interim");
}

#[test]
fn test_a_turn_past_its_deadline_fails_at_once_and_is_halted() {
    let mut session = Session::new(Some("root"), "");
    let deadline = session.now + Duration::from_secs(1);
    let input = InputEvent::AutomatedTrigger(String::new());
    session.segments.start(1, input, Some(deadline));
    session.drain();
    session.main("STATE_RUNNING");
    session.user_echo(0);
    assert!(session.segments.expired(session.now).is_empty());
    session.now = deadline;
    assert_eq!(session.segments.expired(session.now), [1]);
    let error = AntigravityError::protocol("late");
    session.segments.fail(1, error, session.now);
    session.drain();
    assert!(matches!(session.end(1), Some(Err(_))));
    assert_eq!(session.halts, [1]);
    assert!(session.segments.expired(session.now).is_empty());
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.ends.len(), 1);
    assert!(session.segments.is_quiet());
}

// =============================================================================
// Wakes
// =============================================================================

#[test]
fn test_an_unknown_sender_opens_a_background_turn_that_names_it() {
    let mut session = Session::new(Some("root"), "");
    session.main("STATE_RUNNING");
    session.wake(0, "calendar_7", "ping");
    session.answer(1, "pong");
    session.main("STATE_FULLY_IDLE");
    let (id, origin) = &session.background[0];
    assert_eq!(origin.unknown_sender(), Some("calendar_7"));
    assert!(origin.is_unknown());
    assert_eq!(session.response(*id).text(), "pong");
}

#[test]
fn test_a_command_and_a_subagent_pending_together() {
    // The turn waits for the subagent, whichever state the run rests in,
    // and ends once it has reported, with the command still pending.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    for state in ["STATE_WAITING_FOR_SUBAGENTS", "STATE_WAITING_FOR_TASKS"] {
        session.main(state);
        assert!(session.end(1).is_none(), "{state}");
    }
    session.main("STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.wake(2, "system", "Subagent sub has gone idle.");
    session.answer(3, "final");
    session.main("STATE_WAITING_FOR_TASKS");
    assert_eq!(session.response(1).text(), "final");
    assert!(session.response(1).has_pending_tasks());

    // And the command, ending first, is a turn of its own.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(2, "root/task-1", "done");
    session.answer(3, "command done");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    let (woken, _) = session.background[0];
    assert_eq!(session.response(woken).text(), "command done");
    assert!(session.end(1).is_none());
    session.main("STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.wake(4, "system", "Subagent sub has gone idle.");
    session.answer(5, "final");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "final");
}

#[test]
fn test_a_run_at_rest_without_an_answer_keeps_the_turn() {
    let mut session = Session::at_work();
    session.main("STATE_WAITING_FOR_TASKS");
    assert!(session.end(1).is_none(), "nothing was answered yet");
    session.main("STATE_RUNNING");
    session.wake(2, "root/task-1", "done");
    session.answer(3, "now");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "now");
    assert_eq!(session.response(1).shared_with().len(), 1);
    assert!(session.background.is_empty());
}

#[test]
fn test_inputs_go_out_one_at_a_time() {
    let mut session = Session::new(Some("root"), "");
    session.segments.trigger(7, "ping".to_string());
    session.chat(1);
    assert_eq!(session.sent, [Sender::Trigger(7)]);
    session.main("STATE_RUNNING");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent.len(), 1, "its echo is still due");
    session.main("STATE_RUNNING");
    session.wake(0, "automated_trigger", "ping");
    assert_eq!(session.sent.len(), 1, "the trigger's turn runs");
    session.answer(1, "pong");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent, [Sender::Trigger(7), Sender::Turn(1)]);
}

#[test]
fn test_a_trigger_taken_back_before_its_send_is_not_sent() {
    let mut session = Session::at_work();
    session.segments.trigger(7, "ping".to_string());
    session.segments.forget_trigger(7);
    session.answer(1, "done");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.sent, [Sender::Turn(1)]);
}

#[test]
fn test_a_wake_after_the_answer_says_a_task_was_pending() {
    // The first of two background commands ends before the run comes to rest.
    let mut session = Session::at_work();
    session.answer(1, "started two");
    session.wake(2, "root/task-1", "done");
    assert!(session.response(1).has_pending_tasks());
    // Another sender's says nothing of tasks.
    let mut session = Session::at_work();
    session.answer(1, "done");
    session.wake(2, "automated_trigger", "ping");
    assert!(!session.response(1).has_pending_tasks());
}

#[test]
fn test_a_message_beside_a_delegating_turn_takes_nothing_from_it() {
    // A subagent's message woke chat 1, which has not answered it, when chat
    // 2's message joins the run.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.wake(2, "sub", "a report");
    session.user_echo(3);
    assert!(session.end(1).is_none(), "its subagent still works");
    session.answer(4, "two");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(2).text(), "two");
    assert!(session.end(1).is_none());
}

#[test]
fn test_a_subagents_report_takes_the_reply_from_the_agents_own_turn() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(2, "automated_trigger", "ping");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.wake(3, "system", "Subagent sub has gone idle.");
    session.answer(4, "final");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "final");
    assert_eq!(session.response(1).shared_with(), [TurnOrigin::Trigger]);
    assert_eq!(session.response(100).text(), "");
    assert_eq!(session.response(100).shared_with(), [TurnOrigin::User]);
}

#[test]
fn test_a_report_on_its_way_keeps_its_turn_open() {
    // The subagent ends as chat 2's message arrives: the harness echoes the
    // message first, and one model call answers both.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.user_echo(2);
    assert!(session.end(1).is_none(), "the model has not heard");
    session.wake(3, "system", "Subagent sub has gone idle.");
    session.answer(4, "both");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).shared_with(), [TurnOrigin::User]);
    assert_eq!(session.response(2).text(), "both");
    assert_eq!(session.response(2).shared_with(), [TurnOrigin::User]);
}

#[test]
fn test_a_report_may_come_before_the_subagents_end() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(2, "system", "Subagent sub has gone idle.");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.answer(3, "final");
    session.main("STATE_WAITING_FOR_TASKS");
    assert_eq!(session.response(1).text(), "final");
}

#[test]
fn test_a_subagent_that_wrote_to_the_agent_does_not_report_its_end() {
    // The harness (0.1.24) goes on past such a subagent's end in silence.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(2, "sub", "found it");
    session.answer(3, "final");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert!(session.end(1).is_none(), "it may write again");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.main("STATE_WAITING_FOR_TASKS");
    assert_eq!(session.response(1).text(), "final");
}

#[test]
fn test_a_subagent_given_more_work_first_reports_to_the_turn_before() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(2);
    session.sub("sub", "STATE_FULLY_IDLE");
    // Chat 2 delegates to it before the model has heard for chat 1.
    session.sub("sub", "STATE_RUNNING");
    session.answer(3, "waiting");
    session.wake(4, "system", "Subagent sub has gone idle.");
    session.answer(5, "one");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    assert_eq!(session.response(1).text(), "one");
    assert!(session.end(2).is_none(), "its own report is to come");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.main("STATE_RUNNING");
    session.wake(6, "system", "Subagent sub has gone idle.");
    session.answer(7, "two");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(2).text(), "two");
    assert!(session.response(2).shared_with().is_empty());
}

#[test]
fn test_a_reused_subagents_next_message_may_be_for_either_turn() {
    // It has written for chat 1 and may have again, when chat 2 takes it on.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.wake(1, "sub", "a word");
    session.answer(2, "one");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.main("STATE_RUNNING");
    session.user_echo(3);
    session.sub("sub", "STATE_FULLY_IDLE");
    session.sub("sub", "STATE_RUNNING");
    session.wake(4, "sub", "another word");
    session.answer(5, "two");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "one");
    assert_eq!(session.response(2).text(), "two");
    for id in [1, 2] {
        assert_eq!(session.response(id).shared_with(), [TurnOrigin::User]);
    }
}

#[test]
fn test_a_turn_its_subagent_woke_has_not_answered_yet() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.main("STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.wake(2, "system", "Subagent sub has gone idle.");
    session.main("STATE_WAITING_FOR_TASKS");
    assert!(
        session.end(1).is_none(),
        "the interim answer is not its own"
    );
    session.main("STATE_RUNNING");
    session.answer(3, "final");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "final");
}

// =============================================================================
// Trajectories
// =============================================================================

#[test]
fn test_main_trajectory_idle_finishes_turn() {
    let mut session = Session::at_work();
    session.answer(1, "done");
    assert!(session.end(1).is_none());
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "done");
}

#[test]
fn test_the_first_trajectory_with_no_parent_is_the_main_one() {
    // A harness that did not name the conversation. A subagent's update
    // comes first here, and neither claims nor ends the turn.
    let mut session = Session::new(None, "");
    session.chat(1);
    session.sub("sub", "STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    assert_eq!(session.segments.main, None);
    session.main("STATE_RUNNING");
    assert_eq!(session.segments.main.as_deref(), Some("root"));
    session.user_echo(0);
    session.answer(1, "done");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "done");
}

#[test]
fn test_unknown_main_states_reach_the_turns_diagnosis_and_a_subagents_do_not() {
    let mut session = Session::at_work();
    session.sub("sub", "STATE_SUPER_IDLE");
    let diagnosis = |session: &Session| {
        session
            .segments
            .state(1)
            .expect("the turn goes on")
            .stall_diagnosis("", None)
    };
    assert_eq!(diagnosis(&session), "agent turn");
    session.main("STATE_HYPER_IDLE");
    assert!(diagnosis(&session).contains("STATE_HYPER_IDLE"));
    // Before the echo too: it is why the echo never came.
    let mut waiting = Session::new(Some("root"), "");
    waiting.chat(1);
    waiting.main("STATE_HYPER_IDLE");
    assert!(diagnosis(&waiting).contains("STATE_HYPER_IDLE"));
}

#[test]
fn test_a_subagents_end_is_not_the_turns() {
    for state in ["STATE_FULLY_IDLE", "STATE_CANCELLED"] {
        let mut session = Session::at_work();
        session.update(json!({
            "trajectoryId": "sub", "parentTrajectoryId": "root", "state": state,
            "error": "sub failed", "stopReason": "STOP_REASON_MAX_TOOL_CALLS_EXCEEDED"
        }));
        // One nobody introduced is not the main one either.
        session.update(json!({"trajectoryId": "stray", "state": state}));
        assert!(session.ends.is_empty(), "{state}");
        session.answer(1, "done");
        session.main("STATE_FULLY_IDLE");
        assert_eq!(session.response(1).stop_reason(), None);
    }
}

#[test]
fn test_events_say_whose_they_are_only_when_known() {
    let mut session = Session::at_work();
    for (id, parent) in [
        (Some("root"), None),
        (Some("sub"), Some("root")),
        (Some("stray"), None),
        (None, None),
    ] {
        session.step(json!({
            "trajectoryId": id, "parentTrajectoryId": parent, "stepIndex": 1,
            "state": "STATE_ACTIVE", "source": "SOURCE_MODEL", "target": "TARGET_USER",
            "textDelta": "x"
        }));
    }
    let whose: Vec<(Option<&str>, Option<bool>)> = session
        .events
        .iter()
        .filter_map(|(_, event)| match event {
            AgentEvent::TextDelta { trajectory, .. } => {
                Some((trajectory.id.as_deref(), trajectory.is_subagent))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        whose,
        [
            (Some("root"), Some(false)),
            (Some("sub"), Some(true)),
            (Some("stray"), None),
            (None, None),
        ]
    );
}

#[test]
fn test_stop_reason_surfaces_on_the_finished_response() {
    for (wire, expected) in [
        (
            "STOP_REASON_QUOTA_EXHAUSTED",
            Some(StopReason::QuotaExhausted),
        ),
        // The wire's "normal completion": not surfaced.
        ("STOP_REASON_UNSPECIFIED", None),
    ] {
        let mut session = Session::at_work();
        session.answer(1, "done");
        session.update(json!({
            "trajectoryId": "root", "state": "STATE_FULLY_IDLE", "stopReason": wire
        }));
        assert_eq!(
            session.response(1).stop_reason(),
            expected.as_ref(),
            "{wire}"
        );
    }
}

// =============================================================================
// Failures
// =============================================================================

#[test]
fn test_a_failed_trajectory_names_its_kind() {
    let cases = [
        (
            "STATE_FULLY_IDLE",
            "MCP load failed",
            TurnFailure::Trajectory,
        ),
        ("STATE_CANCELLED", "halted", TurnFailure::Cancelled),
    ];
    for (state, error, expected) in cases {
        let mut session = Session::at_work();
        session.chat(2);
        session.update(json!({"trajectoryId": "root", "state": state, "error": error}));
        assert_eq!(session.failure(1), (expected, error), "{state}");
        // Only an error that ends the harness's run ends the session.
        assert_eq!(session.over.is_empty(), !expected.ends_session());
    }
    // 0.1.18 emits unpopulated strings explicitly: a blank error is none.
    let mut session = Session::at_work();
    session.answer(1, "done");
    session.update(json!({"trajectoryId": "root", "state": "STATE_FULLY_IDLE", "error": ""}));
    session.response(1);
    // A cancel with no reason says so, and one before any step fails the
    // turn all the same.
    let mut session = Session::at_work();
    session.main("STATE_CANCELLED");
    assert_eq!(
        session.failure(1),
        (TurnFailure::Cancelled, "no reason given")
    );
}

#[test]
fn test_a_run_that_fails_before_the_echo_fails_the_message_sent() {
    let mut session = Session::new(Some("root"), "");
    session.chat(1);
    session.update(json!({
        "trajectoryId": "root", "state": "STATE_FULLY_IDLE", "error": "MCP load failed"
    }));
    assert_eq!(
        session.failure(1),
        (TurnFailure::Trajectory, "MCP load failed")
    );
    assert_eq!(session.over, [TurnFailure::Trajectory]);
}

#[test]
fn test_a_denied_message_fails_from_the_clients_verdict() {
    // On a harness at rest the run then ends with the reason, in one of two
    // states, which is no one's end by then.
    for state in ["STATE_CANCELLED", "STATE_FULLY_IDLE"] {
        let mut session = Session::new(Some("root"), "");
        session.chat(1);
        session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
            pre_turn_args: Some(PreTurnArgs {
                trajectory_id: Some("root".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        })));
        let denied = Some("no-9920".to_string());
        session
            .segments
            .note(Some(1), Note::PreTurn { denied }, session.now);
        session.drain();
        assert_eq!(session.failure(1), (TurnFailure::Denied, "no-9920"));
        session.chat(2);
        assert_eq!(session.sent.len(), 1, "the denied run has not ended");
        session.update(json!({"trajectoryId": "root", "state": state, "error": "no-9920"}));
        assert_eq!(session.sent, [Sender::Turn(1), Sender::Turn(2)]);
        assert!(session.over.is_empty(), "{state}");
        assert!(session.end(2).is_none(), "{state}");
    }
}

#[test]
fn test_a_denied_messages_reason_does_not_fail_the_turn_at_work() {
    // Chat 1 waits for its subagent when chat 2 is denied.
    let mut session = Session::at_work();
    session.sub("sub", "STATE_RUNNING");
    session.answer(1, "interim");
    session.main("STATE_WAITING_FOR_SUBAGENTS");
    session.chat(2);
    session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
        pre_turn_args: Some(PreTurnArgs::default()),
        ..Default::default()
    })));
    let denied = Some("no-9921".to_string());
    session
        .segments
        .note(Some(2), Note::PreTurn { denied }, session.now);
    session.update(json!({
        "trajectoryId": "root", "state": "STATE_FULLY_IDLE", "error": "no-9921"
    }));
    assert_eq!(session.failure(2), (TurnFailure::Denied, "no-9921"));
    session.main("STATE_RUNNING");
    session.sub("sub", "STATE_FULLY_IDLE");
    session.wake(2, "system", "Subagent sub has gone idle.");
    session.answer(3, "final");
    session.main("STATE_FULLY_IDLE");
    assert_eq!(session.response(1).text(), "final");
}

#[test]
fn test_a_subagents_pre_turn_denial_is_not_the_chats() {
    // Chat 1 waits for its subagent and chat 2's message is on its way when
    // a subagent's pre-turn hook asks: the announced one's, or one's the
    // harness has not announced.
    for asking in ["sub", "unannounced"] {
        let mut session = Session::at_work();
        session.sub("sub", "STATE_RUNNING");
        session.answer(1, "interim");
        session.main("STATE_WAITING_FOR_SUBAGENTS");
        session.chat(2);
        session.receive(OutputPayload::CallHookRequest(Box::new(CallHookRequest {
            pre_turn_args: Some(PreTurnArgs {
                trajectory_id: Some(asking.to_string()),
                ..Default::default()
            }),
            ..Default::default()
        })));
        assert_eq!(session.asked, [(Some(1), false)], "{asking}");
        let denied = Some("no".to_string());
        session
            .segments
            .note(Some(1), Note::PreTurn { denied }, session.now);
        session.drain();
        assert!(session.ends.is_empty(), "{asking}: {:?}", session.ends);
    }
}

#[test]
fn test_an_error_on_a_non_terminal_update_fails_the_turn_at_its_end() {
    // 0.1.23, after a delegation: the main trajectory's error arrives while
    // it waits for subagents, and the idle that follows carries none.
    for (step, expected) in [
        (Some(503), TurnFailure::ModelBackend { status: 503 }),
        (None, TurnFailure::Trajectory),
    ] {
        let mut session = Session::at_work();
        session.answer(1, "interim");
        if let Some(code) = step {
            session.step(system_error_step("root", None, Some(2), code));
        }
        session.update(json!({
            "trajectoryId": "root", "state": "STATE_WAITING_FOR_TASKS",
            "error": "model unreachable: Error 503"
        }));
        // A later update without the error does not clear it.
        session.update(json!({"trajectoryId": "root", "state": "STATE_RUNNING", "error": ""}));
        assert!(session.end(1).is_none());
        session.main("STATE_FULLY_IDLE");
        assert_eq!(
            session.failure(1),
            (expected, "model unreachable: Error 503")
        );
    }
}

/// A system error step on `trajectory` at `index` with HTTP status `code`,
/// as harness 0.1.23 reports a failed model call (`parent` marks a
/// subagent's). Proto3 JSON omits a zero, so a step with no index is step 0.
fn system_error_step(
    trajectory: &str,
    parent: Option<&str>,
    index: Option<u32>,
    code: u32,
) -> Value {
    json!({
        "trajectoryId": trajectory, "parentTrajectoryId": parent, "stepIndex": index,
        "state": "STATE_ERROR", "source": "SOURCE_SYSTEM",
        "error": {"errorMessage": "Agent execution terminated due to error.", "httpCode": code}
    })
}

#[test]
fn test_only_the_main_trajectorys_last_backend_failure_names_the_turns() {
    /// Feeds `steps` to a turn, then ends the run with an error; returns
    /// the turn's kind.
    fn failure_after(steps: &[Value]) -> TurnFailure {
        let mut session = Session::at_work();
        for step in steps {
            session.step(step.clone());
        }
        session.update(json!({
            "trajectoryId": "root", "state": "STATE_FULLY_IDLE", "error": "run ended"
        }));
        session.failure(1).0
    }
    let later_step = |index: u32| {
        json!({
            "trajectoryId": "root", "stepIndex": index, "state": "STATE_ACTIVE",
            "source": "SOURCE_MODEL"
        })
    };
    // The main trajectory's call fails with no retries left: the turn's
    // failure is that one, re-delivered or not.
    let failed = system_error_step("root", None, Some(1), 503);
    assert_eq!(
        failure_after(&[failed.clone(), failed.clone()]),
        TurnFailure::ModelBackend { status: 503 }
    );
    // After a delegation, 0.1.23 can follow that 503 with a done system
    // step, its message to the model that the subagent went idle, before
    // going idle: the harness did not go on past the failed call, so the
    // failure is still the 503.
    let system_done = json!({
        "trajectoryId": "root", "stepIndex": 2, "state": "STATE_DONE",
        "source": "SOURCE_SYSTEM", "target": "TARGET_MODEL",
        "text": "[Message] sender=system content=Subagent sub has gone idle."
    });
    assert_eq!(
        failure_after(&[failed.clone(), system_done]),
        TurnFailure::ModelBackend { status: 503 }
    );
    // A 503 the harness retried (0.1.23 reports it the same way), then the
    // retry's step: an error that ends the turn later is the harness's
    // own, as is a later step's that carries no HTTP status (an invalid
    // tool call with no output retries left, `httpCode` 0).
    assert_eq!(
        failure_after(&[failed.clone(), later_step(2)]),
        TurnFailure::Trajectory
    );
    assert_eq!(
        failure_after(&[failed.clone(), system_error_step("root", None, Some(2), 0)]),
        TurnFailure::Trajectory
    );
    // A subagent's failed call is the subagent's (PR #548 review): the
    // main trajectory's own error that ends the turn is not a 503.
    assert_eq!(
        failure_after(&[system_error_step("sub", Some("root"), Some(1), 503)]),
        TurnFailure::Trajectory
    );
    // The last of several failures on the main trajectory counts.
    assert_eq!(
        failure_after(&[failed, system_error_step("root", None, Some(3), 500)]),
        TurnFailure::ModelBackend { status: 500 }
    );
    let unindexed_503 = system_error_step("root", None, None, 503);
    assert_eq!(
        failure_after(std::slice::from_ref(&unindexed_503)),
        TurnFailure::ModelBackend { status: 503 }
    );
    assert_eq!(
        failure_after(&[unindexed_503, later_step(1)]),
        TurnFailure::Trajectory
    );
}

#[test]
fn test_a_fatal_model_error_fails_the_turn_and_the_session_at_the_step() {
    let mut session = Session::at_work();
    session.chat(2);
    session.step(system_error_step("root", None, Some(1), 401));
    let failure = TurnFailure::ModelBackend { status: 401 };
    assert_eq!(session.failure(1).0, failure);
    assert_eq!(session.over, [failure]);
    assert_eq!(session.segments.close(), [2], "the driver fails the rest");
}

// =============================================================================
// Usage
// =============================================================================

fn tokens(outcome: &Result<ChatResponse, AntigravityError>) -> Option<u64> {
    let usage = outcome.as_ref().expect("a response").usage()?;
    usage.total_token_count
}

#[test]
fn test_each_turn_has_the_tokens_it_used_itself() {
    // Every model call in the capture uses two tokens, and the harness
    // reports the session's sum.
    let mut session = Session::captured(BACKGROUND_COMMAND);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForTasks);
    session.chat(2);
    session.play_to(&TrajectoryState::Idle);
    let used: Vec<_> = session
        .ends
        .iter()
        .map(|(id, outcome)| (*id, tokens(outcome)))
        .collect();
    // The delegating chat called the model twice: for the command, and for
    // its answer.
    assert_eq!(used, [(1, Some(4)), (2, Some(2)), (100, Some(2))]);
    let total = session.usage.total().and_then(|u| u.total_token_count);
    assert_eq!(total, Some(8));
}

#[test]
fn test_a_subagents_tokens_go_to_the_turn_that_delegated() {
    let mut session = Session::captured(SUBAGENT);
    session.chat(1);
    session.play_to(&TrajectoryState::WaitingForSubagents);
    session.chat(2);
    session.play_to(&TrajectoryState::Idle);
    let used: BTreeMap<_, _> = session
        .ends
        .iter()
        .map(|(id, outcome)| (*id, tokens(outcome)))
        .collect();
    // The first chat's three calls and its subagent's one; the second's one.
    assert_eq!(used, BTreeMap::from([(1, Some(8)), (2, Some(2))]));
    let by_trajectory = session.usage.by_trajectory();
    assert_eq!(by_trajectory[MAIN].total_token_count, Some(8));
    assert_eq!(by_trajectory[SUB].total_token_count, Some(2));
}

#[path = "segments/stop_tests.rs"]
mod stop_tests;

#[path = "segments/end_tests.rs"]
mod end_tests;
