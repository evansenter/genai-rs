//! [`Segments`] against a simulated harness, through random sessions.
//!
//! [`Harness`] keeps the rules seen on localharness 0.1.24 (the dated record
//! is in `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`): when it echoes an input, what
//! it calls the model with, how a subagent reports, and what a halt does. It
//! also knows what the client cannot see: whose input each reply answers and
//! whose work each request is. The sessions, and what is checked of them, are
//! in `session_tests.rs`.
//!
//! `PROPTEST_CASES=300000 cargo nextest run --features antigravity
//! -E 'test(/model_tests/)'` runs it for longer.

use std::collections::BTreeSet;

use super::*;
use crate::antigravity::hooks::LifecycleHooks;
use crate::antigravity::protocol::{
    ActionError, CallHookRequest, LifecycleHook, OutputPayload, PreTurnArgs, StepSource, StepState,
    StepTarget, StepUpdate, StopArgs, ToolCall, TrajectoryStateUpdate,
};

#[path = "session_tests.rs"]
mod session_tests;

const ROOT: &str = "root";

/// The stop hook's answer that has the model go on.
const GO_ON: &str = "go on";

/// Whose work something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Party {
    Chat(TurnId),
    Trigger(u64),
    Task(usize),
}

type Parties = BTreeSet<Party>;

/// What the client sends.
#[derive(Debug, Clone)]
enum Up {
    Input(Sender),
    /// `true` when a caller's stop asked for it.
    Halt(bool),
    /// An answer to the request of this number, a refusal with its reason.
    Answer(usize, Option<String>),
}

/// What waits for the main trajectory's next model call.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Message {
    Input(Sender),
    Task(usize),
    /// This subagent went idle or failed, done with its work for these.
    Report(usize, Parties),
    /// This subagent called `send_message`, at work for these.
    Word(usize, Parties),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Waiting,
    /// Running, with the inbox to echo before the next model call.
    Starting,
    Thinking,
    /// Waiting for the client's answer to this request.
    Asking(usize),
    /// Its reply is out, and the client's stop hook has this request. It
    /// acts on no halt until it has the answer.
    Stopping(usize),
}

#[derive(Debug, Clone)]
struct Worker {
    /// The worker that delegated to it, if not the main trajectory.
    parent: Option<usize>,
    /// Whom its work is for.
    parties: Parties,
    alive: bool,
    /// Stopped by the model, for good.
    killed: bool,
    asking: Option<usize>,
    /// At rest until a worker of its own ends.
    waiting: bool,
    /// It sent the agent a message, after which it does not report.
    has_written: bool,
}

impl Worker {
    /// Whether the main trajectory can give it more to do.
    const fn is_done(&self) -> bool {
        !self.alive && !self.killed && self.parent.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    Tool,
    PreTurn,
    Stop,
}

#[derive(Debug, Clone)]
struct Asked {
    kind: RequestKind,
    parties: Parties,
}

/// One message to the client, with what it means.
#[derive(Debug)]
struct Down {
    payload: OutputPayload,
    truth: Truth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Truth {
    Nothing,
    /// This input's echo.
    Echo(Party),
    /// The reply of this number is complete.
    Reply(usize),
    /// The request of this number.
    Request(usize),
    MainRunning,
    /// The main trajectory rests, this rest of [`Harness::rests`].
    MainWaiting(usize),
    /// The end of a run, which a denied message's end is not.
    MainIdle,
    /// A worker ended while the main trajectory was at rest, and still is.
    WorkerIdle(usize),
}

#[derive(Debug, Clone, Copy)]
enum HarnessMove {
    Read,
    Main,
    Worker(usize),
    Task(usize),
    LateIdle,
}

#[derive(Debug)]
struct Harness {
    has_hooks: bool,
    has_stop_hook: bool,
    /// Whether a client with a post-turn hook has it make that call.
    asks_post_turn: bool,
    /// It has stopped doing anything.
    is_hung: bool,
    phase: Phase,
    inbox: VecDeque<Message>,
    /// Whom the next reply answers.
    asking: Parties,
    index: u32,
    workers: Vec<Worker>,
    tasks: BTreeSet<usize>,
    tasks_seen: usize,
    /// The input held at its pre-turn hook, with the hook's request.
    held: Option<(TurnId, usize)>,
    /// A halt read, and not acted on yet.
    halting: Option<bool>,
    /// The runs a caller's halt cut were for these.
    cut: Parties,
    asked: Vec<Asked>,
    /// Whom each reply answers.
    replies: Vec<Parties>,
    /// Workers whose going idle, or failing, is told after their report.
    late_idle: Vec<(usize, bool)>,
    /// Who has a reply, and nothing more to come, at each rest.
    rests: Vec<Parties>,
    /// Whose worker was stopped without a word to the client.
    untold: Parties,
    /// The input it failed to take up, which ended the session.
    dropped: Option<Party>,
    up: VecDeque<Up>,
    down: VecDeque<Down>,
}

fn worker_id(worker: usize) -> String {
    format!("sub-{worker:04}")
}

impl Harness {
    fn new(has_hooks: bool, has_stop_hook: bool) -> Self {
        Self {
            has_hooks,
            has_stop_hook,
            asks_post_turn: LifecycleHooks {
                post_turn: Some(Arc::new(|_| ())),
                ..Default::default()
            }
            .enabled()
            .contains(&LifecycleHook::PostTurn),
            is_hung: false,
            phase: Phase::Idle,
            inbox: VecDeque::new(),
            asking: Parties::new(),
            index: 0,
            workers: Vec::new(),
            tasks: BTreeSet::new(),
            tasks_seen: 0,
            held: None,
            halting: None,
            cut: Parties::new(),
            asked: Vec::new(),
            replies: Vec::new(),
            late_idle: Vec::new(),
            rests: Vec::new(),
            untold: Parties::new(),
            dropped: None,
            up: VecDeque::new(),
            down: VecDeque::new(),
        }
    }

    fn moves(&self) -> Vec<HarnessMove> {
        let mut moves = Vec::new();
        if self.dropped.is_some() || self.is_hung {
            return moves;
        }
        if self.halting.is_some() || matches!(self.phase, Phase::Starting | Phase::Thinking) {
            moves.push(HarnessMove::Main);
        }
        if self.readable().is_some() {
            moves.push(HarnessMove::Read);
        }
        if self.halting.is_none() {
            moves.extend(
                self.workers
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| w.alive && !w.waiting && w.asking.is_none())
                    .map(|(worker, _)| HarnessMove::Worker(worker)),
            );
            moves.extend(self.tasks.iter().map(|task| HarnessMove::Task(*task)));
        }
        if !self.late_idle.is_empty() {
            moves.push(HarnessMove::LateIdle);
        }
        moves
    }

    /// Which message it reads next, if it reads now: the first. A halt is
    /// acted on before anything behind it is read, and so is an input at its
    /// pre-turn hook.
    ///
    /// At a stop hook a halt waits for the hook's answer. One with an input
    /// between the two, sent after an idle that was not the halt's, hangs
    /// harness 0.1.24 for good. The client cannot tell, so this one reads on.
    fn readable(&self) -> Option<usize> {
        if matches!(self.phase, Phase::Stopping(_)) {
            let is_free = |up: &Up| matches!(up, Up::Answer(..));
            return match self.up.front()? {
                Up::Input(_) if self.held.is_none() => Some(0),
                _ => self.up.iter().position(is_free),
            };
        }
        let is_held = matches!(self.up.front()?, Up::Input(_)) && self.held.is_some();
        (self.halting.is_none() && !is_held).then_some(0)
    }

    fn make(&mut self, chosen: HarnessMove, choice: u8) {
        match chosen {
            HarnessMove::Read => self.read(choice),
            HarnessMove::Main => {
                if let Some(asked_for) = self.halting {
                    self.stop(asked_for, choice);
                } else if self.phase == Phase::Starting {
                    self.echo_inbox();
                    self.phase = Phase::Thinking;
                } else {
                    self.think(choice);
                }
            }
            HarnessMove::Worker(worker) => self.work(worker, choice),
            HarnessMove::Task(task) => {
                self.tasks.remove(&task);
                self.arrive(Message::Task(task));
            }
            HarnessMove::LateIdle => self.tell_late_idle(),
        }
    }

    fn read(&mut self, choice: u8) {
        let next = self.readable().and_then(|next| self.up.remove(next));
        match next.expect("something to read") {
            // It comes just as something else has started a run.
            Up::Input(sender) if self.phase == Phase::Starting && choice.is_multiple_of(4) => {
                self.dropped = Some(match sender {
                    Sender::Turn(turn) => Party::Chat(turn),
                    Sender::Trigger(number) => Party::Trigger(number),
                });
                self.inbox.push_back(Message::Input(sender));
                self.echo_inbox();
                self.phase = Phase::Idle;
                self.main(TrajectoryState::Idle, None, Truth::MainIdle);
            }
            Up::Input(Sender::Turn(turn)) if self.has_hooks => {
                let number = self.ask(RequestKind::PreTurn, Parties::from([Party::Chat(turn)]));
                self.held = Some((turn, number));
                self.pre_turn(number);
            }
            Up::Input(sender) => self.arrive(Message::Input(sender)),
            Up::Halt(asked_for) => {
                if self.phase != Phase::Idle {
                    self.halting = Some(asked_for);
                }
            }
            Up::Answer(number, refusal) => self.answered(number, refusal),
        }
    }

    fn answered(&mut self, number: usize, refusal: Option<String>) {
        if let Some((turn, _)) = self.held.take_if(|(_, request)| *request == number) {
            match refusal {
                None => self.arrive(Message::Input(Sender::Turn(turn))),
                // A run under way says nothing of it.
                Some(reason) if matches!(self.phase, Phase::Idle | Phase::Waiting) => {
                    self.main(TrajectoryState::Cancelled, Some(reason), Truth::Nothing);
                }
                Some(_) => {}
            }
        } else if self.phase == Phase::Asking(number) {
            self.phase = Phase::Starting;
        } else if self.phase == Phase::Stopping(number) {
            if refusal.as_deref() == Some(GO_ON) {
                self.asking = self.replies.last().expect("a reply").clone();
                let (source, target) = (StepSource::System, StepTarget::Model);
                self.main_step(source, target, GO_ON.to_string(), Truth::Nothing);
                self.phase = Phase::Starting;
            } else {
                self.rest();
                if !self.inbox.is_empty() {
                    self.start();
                }
            }
        } else if let Some(id) = self.workers.iter().position(|w| w.asking == Some(number)) {
            self.workers[id].asking = None;
        }
    }

    /// A message for the model, which starts a run that is at rest.
    fn arrive(&mut self, message: Message) {
        self.inbox.push_back(message);
        if matches!(self.phase, Phase::Idle | Phase::Waiting) {
            self.start();
        }
    }

    fn start(&mut self) {
        self.main(TrajectoryState::Running, None, Truth::MainRunning);
        self.phase = Phase::Starting;
    }

    fn echo_inbox(&mut self) {
        while let Some(message) = self.inbox.pop_front() {
            let (sender, content, parties, truth) = match message {
                Message::Input(Sender::Turn(turn)) => {
                    let party = Party::Chat(turn);
                    (
                        None,
                        String::new(),
                        Parties::from([party]),
                        Truth::Echo(party),
                    )
                }
                Message::Input(Sender::Trigger(number)) => {
                    let party = Party::Trigger(number);
                    let sender = Some("automated_trigger".to_string());
                    (
                        sender,
                        String::new(),
                        Parties::from([party]),
                        Truth::Echo(party),
                    )
                }
                Message::Task(task) => {
                    let party = Party::Task(task);
                    let sender = Some(format!("{ROOT}/task-{task}"));
                    (
                        sender,
                        String::new(),
                        Parties::from([party]),
                        Truth::Echo(party),
                    )
                }
                Message::Report(worker, parties) => (
                    Some("system".to_string()),
                    format!("Subagent {} has gone idle.", worker_id(worker)),
                    parties,
                    Truth::Nothing,
                ),
                Message::Word(worker, parties) => (
                    Some(worker_id(worker)),
                    "a word".to_string(),
                    parties,
                    Truth::Nothing,
                ),
            };
            self.asking.extend(parties);
            let (source, text) = match sender {
                None => (StepSource::User, "a message".to_string()),
                Some(sender) => (
                    StepSource::System,
                    format!("[Message] timestamp=t sender={sender} priority=p content={content}"),
                ),
            };
            self.main_step(source, StepTarget::Model, text, truth);
        }
    }

    /// One model call: what the main trajectory does next.
    fn think(&mut self, choice: u8) {
        let parties = self.asking.clone();
        match choice % 16 {
            0..=2 => {
                let number = self.ask(RequestKind::Tool, parties);
                self.phase = Phase::Asking(number);
                self.tool_call(number, ROOT);
            }
            3..=6 if self.workers.len() < 6 => {
                self.delegate(None, parties);
                self.called_tool();
            }
            7 if self.tasks_seen < 6 => {
                self.tasks.insert(self.tasks_seen);
                self.tasks_seen += 1;
                self.called_tool();
            }
            // A subagent that is done, given more to do.
            8 if self.workers.iter().any(Worker::is_done) => {
                let id = self.workers.iter().position(Worker::is_done).expect("one");
                self.tell_late_idle();
                let worker = &mut self.workers[id];
                worker.parties = parties;
                worker.alive = true;
                worker.has_written = false;
                worker.asking = None;
                self.worker_state(id, TrajectoryState::Running);
                self.called_tool();
            }
            9 if self.workers.iter().any(|w| w.alive && w.parent.is_none()) => {
                let mut alive = (0..self.workers.len())
                    .filter(|id| self.workers[*id].alive && self.workers[*id].parent.is_none());
                self.kill(alive.next_back().expect("one"));
                self.called_tool();
            }
            _ => self.reply(choice),
        }
    }

    fn delegate(&mut self, parent: Option<usize>, parties: Parties) {
        self.workers.push(Worker {
            parent,
            parties,
            alive: true,
            killed: false,
            asking: None,
            waiting: false,
            has_written: false,
        });
        self.worker_state(self.workers.len() - 1, TrajectoryState::Running);
    }

    /// Stops a worker and those it delegated to, with no report. Of one at
    /// rest it says nothing.
    fn kill(&mut self, id: usize) {
        for other in 0..self.workers.len() {
            if self.workers[other].parent == Some(id) && self.workers[other].alive {
                self.kill(other);
            }
        }
        self.workers[id].alive = false;
        self.workers[id].killed = true;
        self.workers[id].asking = None;
        if std::mem::take(&mut self.workers[id].waiting) {
            self.untold.extend(self.workers[id].parties.iter().copied());
        } else {
            self.worker_state(id, TrajectoryState::Idle);
        }
    }

    /// The model called a builtin tool, whose result it answers next.
    fn called_tool(&mut self) {
        self.main_step(
            StepSource::Model,
            StepTarget::Environment,
            String::new(),
            Truth::Nothing,
        );
        self.phase = Phase::Starting;
    }

    fn reply(&mut self, choice: u8) {
        // The report that woke it is followed by its subagent's end, at the
        // latest here.
        self.tell_late_idle();
        let number = self.replies.len();
        self.replies.push(std::mem::take(&mut self.asking));
        let text = format!("r{number}");
        self.main_step(
            StepSource::Model,
            StepTarget::User,
            text,
            Truth::Reply(number),
        );
        // The last of a subagent is heard in the same run. Anything else may
        // find it ended.
        let is_last = |message: &Message| match message {
            Message::Report(..) => true,
            Message::Word(worker, _) => !self.workers[*worker].alive,
            Message::Input(_) | Message::Task(_) => false,
        };
        let goes_on =
            self.inbox.iter().any(is_last) || (!self.inbox.is_empty() && choice & 0x80 == 0);
        if goes_on {
            self.phase = Phase::Starting;
            return;
        }
        let working = self.workers.iter().any(|worker| worker.alive);
        if self.has_stop_hook && self.inbox.is_empty() && !working && self.tasks.is_empty() {
            let number = self.ask(RequestKind::Stop, self.replies[number].clone());
            self.phase = Phase::Stopping(number);
            self.stop_hook(number);
            return;
        }
        self.rest();
        if !self.inbox.is_empty() {
            self.start();
        }
    }

    /// Records who has a reply and nothing more to come.
    fn free(&mut self) -> usize {
        let mut free: Parties = self.replies.iter().flatten().copied().collect();
        let working = self.workers.iter().filter(|worker| worker.alive);
        let waited = working.flat_map(|worker| &worker.parties);
        let due = self.inbox.iter().filter_map(|message| match message {
            Message::Report(_, parties) | Message::Word(_, parties) => Some(parties),
            Message::Input(_) | Message::Task(_) => None,
        });
        for party in waited.chain(due.flatten()).chain(&self.untold) {
            free.remove(party);
        }
        self.rests.push(free);
        self.rests.len() - 1
    }

    fn rest(&mut self) {
        let working = self.workers.iter().any(|worker| worker.alive);
        let (state, truth) = if working {
            let rest = self.free();
            (
                TrajectoryState::WaitingForSubagents,
                Truth::MainWaiting(rest),
            )
        } else if self.tasks.is_empty() {
            (TrajectoryState::Idle, Truth::MainIdle)
        } else {
            let rest = self.free();
            (TrajectoryState::WaitingForTasks, Truth::MainWaiting(rest))
        };
        self.phase = if state == TrajectoryState::Idle {
            Phase::Idle
        } else {
            Phase::Waiting
        };
        self.main(state, None, truth);
    }

    /// Acts on a halt.
    fn stop(&mut self, asked_for: bool, choice: u8) {
        self.halting = None;
        // It makes the post-turn call from here, and never reads the answer.
        self.is_hung = self.asks_post_turn
            && self.phase == Phase::Waiting
            && self.workers.iter().any(|worker| worker.alive);
        for id in 0..self.workers.len() {
            if self.workers[id].alive {
                self.workers[id].alive = false;
                self.workers[id].asking = None;
                self.workers[id].waiting = false;
                self.worker_state(id, TrajectoryState::Idle);
            }
        }
        if self.is_hung {
            return;
        }
        self.tasks.clear();
        self.tell_late_idle();
        if asked_for {
            self.cut.extend(self.asking.iter().copied());
            self.cut
                .extend(self.inbox.iter().filter_map(|message| match message {
                    Message::Input(Sender::Turn(turn)) => Some(Party::Chat(*turn)),
                    Message::Input(Sender::Trigger(number)) => Some(Party::Trigger(*number)),
                    Message::Task(task) => Some(Party::Task(*task)),
                    Message::Report(..) | Message::Word(..) => None,
                }));
        }
        let is_report = |m: &Message| matches!(m, Message::Report(..) | Message::Word(..));
        let only_reports = self.inbox.iter().all(is_report);
        if !only_reports && self.asking.is_empty() && choice.is_multiple_of(4) {
            // The input that had just woken it is answered all the same: seen
            // with a trigger's.
            return;
        }
        if !only_reports && choice % 4 != 1 {
            self.echo_inbox();
        }
        self.asking.clear();
        self.main(TrajectoryState::Idle, None, Truth::MainIdle);
        self.phase = Phase::Idle;
        // A report waits for the next run. An input starts one.
        if !self.inbox.iter().all(is_report) {
            self.start();
        }
    }

    fn work(&mut self, id: usize, choice: u8) {
        match choice % 8 {
            0 | 1 => {
                let number = self.ask(RequestKind::Tool, self.workers[id].parties.clone());
                self.workers[id].asking = Some(number);
                self.tool_call(number, &worker_id(id));
            }
            2 => {
                self.workers[id].has_written = true;
                self.arrive(Message::Word(id, self.workers[id].parties.clone()));
            }
            3 if self.workers[id].parent.is_none() && self.workers.len() < 6 => {
                self.delegate(Some(id), self.workers[id].parties.clone());
            }
            _ if self.has_workers(id) => {
                self.workers[id].waiting = true;
                self.worker_state(id, TrajectoryState::WaitingForSubagents);
            }
            _ => self.worker_done(id, choice),
        }
    }

    fn has_workers(&self, id: usize) -> bool {
        self.workers.iter().any(|w| w.alive && w.parent == Some(id))
    }

    fn worker_done(&mut self, id: usize, choice: u8) {
        self.workers[id].alive = false;
        let fails = choice & 0x40 != 0;
        if fails {
            self.worker_fails(id);
        }
        if let Some(parent) = self.workers[id].parent {
            self.nested_done(id, parent, fails, choice);
            return;
        }
        if self.workers[id].has_written && !fails {
            self.worker_state(id, TrajectoryState::Idle);
            if self.phase == Phase::Waiting && !self.workers.iter().any(|worker| worker.alive) {
                self.rest();
            }
            return;
        }
        let report = Message::Report(id, self.workers[id].parties.clone());
        match choice % 3 {
            // Told before the run it wakes, during it, and after the report.
            0 => {
                self.worker_ends(id, fails);
                self.arrive(report);
            }
            1 => {
                self.arrive(report);
                self.worker_ends(id, fails);
            }
            _ => {
                self.arrive(report);
                self.late_idle.push((id, fails));
            }
        }
    }

    /// A nested worker reports to its parent, which goes on, or goes idle
    /// unreported when the nested one had sent the agent a message.
    fn nested_done(&mut self, id: usize, parent: usize, fails: bool, choice: u8) {
        let wakes = self.workers[parent].waiting && !self.has_workers(parent);
        if self.workers[id].has_written && !fails {
            self.worker_state(id, TrajectoryState::Idle);
            if wakes {
                self.workers[parent].waiting = false;
                self.workers[parent].alive = false;
                self.worker_state(parent, TrajectoryState::Idle);
                if self.phase == Phase::Waiting && !self.workers.iter().any(|w| w.alive) {
                    self.rest();
                }
            }
            return;
        }
        if choice.is_multiple_of(3) {
            self.worker_ends(id, fails);
        }
        if std::mem::take(&mut self.workers[parent].waiting) {
            self.worker_state(parent, TrajectoryState::Running);
        }
        if !choice.is_multiple_of(3) {
            self.worker_ends(id, fails);
        }
    }

    fn tell_late_idle(&mut self) {
        for (id, fails) in std::mem::take(&mut self.late_idle) {
            self.worker_ends(id, fails);
        }
    }

    // What it tells the client.

    fn ask(&mut self, kind: RequestKind, parties: Parties) -> usize {
        self.asked.push(Asked { kind, parties });
        self.asked.len() - 1
    }

    fn send(&mut self, payload: OutputPayload, truth: Truth) {
        self.down.push_back(Down { payload, truth });
    }

    fn pre_turn(&mut self, number: usize) {
        let request = CallHookRequest {
            request_id: Some(number.to_string()),
            pre_turn_args: Some(PreTurnArgs {
                trajectory_id: Some(ROOT.to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.send(
            OutputPayload::CallHookRequest(Box::new(request)),
            Truth::Request(number),
        );
    }

    fn stop_hook(&mut self, number: usize) {
        let request = CallHookRequest {
            request_id: Some(number.to_string()),
            stop_args: Some(StopArgs {
                trajectory_id: Some(ROOT.to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.send(
            OutputPayload::CallHookRequest(Box::new(request)),
            Truth::Request(number),
        );
    }

    fn tool_call(&mut self, number: usize, trajectory: &str) {
        let call = ToolCall {
            trajectory_id: Some(trajectory.to_string()),
            ..Default::default()
        };
        self.send(OutputPayload::ToolCall(call), Truth::Request(number));
    }

    fn main(&mut self, state: TrajectoryState, error: Option<String>, truth: Truth) {
        let update = TrajectoryStateUpdate {
            trajectory_id: Some(ROOT.to_string()),
            state: Some(state),
            error,
            ..Default::default()
        };
        self.send(OutputPayload::TrajectoryStateUpdate(update), truth);
    }

    fn worker_state(&mut self, id: usize, state: TrajectoryState) {
        self.worker_update(id, state, None);
    }

    fn worker_ends(&mut self, id: usize, fails: bool) {
        let error = fails.then(|| "a model error".to_string());
        self.worker_update(id, TrajectoryState::Idle, error);
    }

    fn parent_id(&self, id: usize) -> String {
        self.workers[id]
            .parent
            .map_or_else(|| ROOT.to_string(), worker_id)
    }

    fn worker_update(&mut self, id: usize, state: TrajectoryState, error: Option<String>) {
        // A report to come is still in nobody's inbox. After the last worker
        // the main trajectory comes to rest anew.
        let is_reported =
            self.workers[id].parent.is_none() && (error.is_some() || !self.workers[id].has_written);
        let truth = if state == TrajectoryState::Idle
            && self.phase == Phase::Waiting
            && self.halting.is_none()
            && !is_reported
            && self.workers.iter().any(|worker| worker.alive)
        {
            Truth::WorkerIdle(self.free())
        } else {
            Truth::Nothing
        };
        let update = TrajectoryStateUpdate {
            trajectory_id: Some(worker_id(id)),
            parent_trajectory_id: Some(self.parent_id(id)),
            state: Some(state),
            error,
            ..Default::default()
        };
        self.send(OutputPayload::TrajectoryStateUpdate(update), truth);
    }

    /// The backend refuses a worker's model call.
    fn worker_fails(&mut self, id: usize) {
        let step = StepUpdate {
            trajectory_id: Some(worker_id(id)),
            parent_trajectory_id: Some(self.parent_id(id)),
            state: Some(StepState::Error),
            source: Some(StepSource::System),
            target: Some(StepTarget::User),
            error: Some(ActionError {
                http_code: Some(400),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.send(OutputPayload::StepUpdate(Box::new(step)), Truth::Nothing);
    }

    fn main_step(&mut self, source: StepSource, target: StepTarget, text: String, truth: Truth) {
        let step = StepUpdate {
            trajectory_id: Some(ROOT.to_string()),
            step_index: Some(self.index),
            state: Some(StepState::Done),
            source: Some(source),
            target: Some(target),
            text: Some(text),
            ..Default::default()
        };
        self.index += 1;
        self.send(OutputPayload::StepUpdate(Box::new(step)), truth);
    }
}
