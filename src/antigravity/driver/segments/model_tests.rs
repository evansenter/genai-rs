//! [`Segments`] against a simulated harness, through random sessions.
//!
//! [`Harness`] keeps the rules seen on localharness 0.1.24 (the dated record
//! is in `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`): when it echoes an input, what
//! it calls the model with, how a subagent reports, and what a halt does. It
//! also knows what the client cannot see: whose input each reply answers and
//! whose work each request is. [`World`] puts the driver's part between the
//! two, with every message, write, answer and clock step at a random moment,
//! and checks after each one what the turns' callers are promised.
//!
//! `PROPTEST_CASES=300000 cargo nextest run --features antigravity
//! -E 'test(/model_tests/)'` runs it for longer.

use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;
use crate::antigravity::protocol::{
    OutputPayload, PreTurnArgs, StepSource, StepState, StepTarget, StepUpdate, ToolCall,
    TrajectoryStateUpdate,
};

const ROOT: &str = "root";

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
    /// This subagent went idle, done with its work for these.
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
}

#[derive(Debug, Clone)]
struct Worker {
    /// Whom its work is for.
    parties: Parties,
    alive: bool,
    asking: Option<usize>,
    /// It sent the agent a message, after which it does not report.
    has_written: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    Tool,
    PreTurn,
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
    MainWaiting,
    /// The end of a run, which a denied message's end is not.
    MainIdle,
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
    /// Workers whose going idle is told after their report.
    late_idle: Vec<usize>,
    up: VecDeque<Up>,
    down: VecDeque<Down>,
}

fn worker_id(worker: usize) -> String {
    format!("sub-{worker:04}")
}

impl Harness {
    fn new(has_hooks: bool) -> Self {
        Self {
            has_hooks,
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
            up: VecDeque::new(),
            down: VecDeque::new(),
        }
    }

    fn moves(&self) -> Vec<HarnessMove> {
        let mut moves = Vec::new();
        if self.halting.is_some() || matches!(self.phase, Phase::Starting | Phase::Thinking) {
            moves.push(HarnessMove::Main);
        }
        // A halt is acted on before anything behind it is read, and so is an
        // input at its pre-turn hook.
        let can_read = match self.up.front() {
            None => false,
            Some(Up::Input(_)) => self.halting.is_none() && self.held.is_none(),
            Some(Up::Halt(_) | Up::Answer(..)) => self.halting.is_none(),
        };
        if can_read {
            moves.push(HarnessMove::Read);
        }
        if self.halting.is_none() {
            moves.extend(
                self.workers
                    .iter()
                    .enumerate()
                    .filter(|(_, worker)| worker.alive && worker.asking.is_none())
                    .map(|(worker, _)| HarnessMove::Worker(worker)),
            );
            moves.extend(self.tasks.iter().map(|task| HarnessMove::Task(*task)));
        }
        if !self.late_idle.is_empty() {
            moves.push(HarnessMove::LateIdle);
        }
        moves
    }

    fn make(&mut self, chosen: HarnessMove, choice: u8) {
        match chosen {
            HarnessMove::Read => self.read(),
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

    fn read(&mut self) {
        match self.up.pop_front().expect("something to read") {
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
                let id = self.workers.len();
                self.workers.push(Worker {
                    parties,
                    alive: true,
                    asking: None,
                    has_written: false,
                });
                self.worker_state(id, TrajectoryState::Running);
                self.called_tool();
            }
            7 if self.tasks_seen < 6 => {
                self.tasks.insert(self.tasks_seen);
                self.tasks_seen += 1;
                self.called_tool();
            }
            // A subagent that is done, given more to do.
            8 if self.workers.iter().any(|worker| !worker.alive) => {
                let id = self.workers.iter().position(|w| !w.alive).expect("one");
                self.tell_late_idle();
                let worker = &mut self.workers[id];
                worker.parties = parties;
                worker.alive = true;
                worker.has_written = false;
                worker.asking = None;
                self.worker_state(id, TrajectoryState::Running);
                self.called_tool();
            }
            _ => self.reply(choice),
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
        self.rest();
        if !self.inbox.is_empty() {
            self.start();
        }
    }

    fn rest(&mut self) {
        let working = self.workers.iter().any(|worker| worker.alive);
        let (state, truth) = if working {
            (TrajectoryState::WaitingForSubagents, Truth::MainWaiting)
        } else if self.tasks.is_empty() {
            (TrajectoryState::Idle, Truth::MainIdle)
        } else {
            (TrajectoryState::WaitingForTasks, Truth::MainWaiting)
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
        for id in 0..self.workers.len() {
            if self.workers[id].alive {
                self.workers[id].alive = false;
                self.workers[id].asking = None;
                self.worker_state(id, TrajectoryState::Idle);
            }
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
            _ => self.worker_done(id, choice),
        }
    }

    fn worker_done(&mut self, id: usize, choice: u8) {
        self.workers[id].alive = false;
        if self.workers[id].has_written {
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
                self.worker_state(id, TrajectoryState::Idle);
                self.arrive(report);
            }
            1 => {
                self.arrive(report);
                self.worker_state(id, TrajectoryState::Idle);
            }
            _ => {
                self.arrive(report);
                self.late_idle.push(id);
            }
        }
    }

    fn tell_late_idle(&mut self) {
        for id in std::mem::take(&mut self.late_idle) {
            self.worker_state(id, TrajectoryState::Idle);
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
        let update = TrajectoryStateUpdate {
            trajectory_id: Some(worker_id(id)),
            parent_trajectory_id: Some(ROOT.to_string()),
            state: Some(state),
            ..Default::default()
        };
        self.send(OutputPayload::TrajectoryStateUpdate(update), Truth::Nothing);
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

/// One thing that happens. The numbers pick among what is possible then.
#[derive(Debug, Clone)]
enum Op {
    Chat(u8),
    Trigger,
    Cancel(u8),
    Harness(u8, u8),
    Deliver(u8),
    /// Goes on with the write in progress.
    Write,
    /// Completes a tool or hook, denying when it can and the second says so.
    Answer(u8, bool),
    Pass(u16),
    /// Everything under way comes to its end.
    Settle,
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => any::<u8>().prop_map(Op::Chat),
        2 => Just(Op::Trigger),
        3 => any::<u8>().prop_map(Op::Cancel),
        20 => any::<(u8, u8)>().prop_map(|(pick, choice)| Op::Harness(pick, choice)),
        14 => (1_u8..6).prop_map(Op::Deliver),
        4 => Just(Op::Write),
        5 => any::<(u8, bool)>().prop_map(|(pick, denied)| Op::Answer(pick, denied)),
        2 => prop_oneof![
            4 => 1_u16..2_000,
            1 => Just(5_000_u16),
            1 => 2_000_u16..40_000,
        ].prop_map(Op::Pass),
        1 => Just(Op::Settle),
    ]
}

#[derive(Debug, Clone, Copy)]
struct Setup {
    has_hooks: bool,
    /// Writes take their time, so a stop can find one part-way.
    slow_writes: bool,
    has_short_timeouts: bool,
}

/// The write in progress.
#[derive(Debug)]
struct Pending {
    up: Up,
    handed: Arc<AtomicBool>,
}

/// The session: the client's side as the driver has it, and the checks.
struct World {
    setup: Setup,
    harness: Harness,
    segments: Segments,
    now: Instant,
    outbox: VecDeque<Up>,
    writing: Option<Pending>,
    /// Each request being answered, by the turn it runs for.
    jobs: Vec<(Option<TurnId>, usize)>,
    chats: TurnId,
    triggers: u64,
    /// The turns not over for their callers.
    live: BTreeSet<TurnId>,
    party_of: BTreeMap<TurnId, Party>,
    turn_of: HashMap<Party, TurnId>,
    /// The turns a caller stopped, and with them those a halt stopped.
    stopped: HashSet<TurnId>,
    /// The turns a caller's halt may cancel.
    in_reach: HashSet<TurnId>,
    /// The turns that were over when each input was echoed.
    over_at_echo: HashMap<Party, HashSet<TurnId>>,
    /// Ended with a response that names no other input.
    ended_alone: HashSet<Party>,
    /// The last reply delivered that answers each party.
    answered: HashMap<Party, usize>,
    denied: HashSet<TurnId>,
    expired: HashSet<TurnId>,
    /// The input sent and not taken up.
    unechoed: Option<Sender>,
    /// A halt went out, and no run has ended since.
    is_halted: bool,
    is_running: bool,
    over: bool,
    log: Vec<String>,
}

/// What the client is doing when it asks for something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// A caller stops a turn, or a stopped message is echoed.
    Stop,
    Other,
}

impl World {
    fn new(setup: Setup) -> Self {
        let timeout = Duration::from_secs(if setup.has_short_timeouts { 20 } else { 300 });
        Self {
            setup,
            harness: Harness::new(setup.has_hooks),
            segments: Segments::new(
                Some(ROOT.to_string()),
                Arc::new(AtomicU64::new(1000)),
                Some(timeout),
            ),
            now: Instant::now(),
            outbox: VecDeque::new(),
            writing: None,
            jobs: Vec::new(),
            chats: 0,
            triggers: 0,
            live: BTreeSet::new(),
            party_of: BTreeMap::new(),
            turn_of: HashMap::new(),
            stopped: HashSet::new(),
            in_reach: HashSet::new(),
            over_at_echo: HashMap::new(),
            ended_alone: HashSet::new(),
            answered: HashMap::new(),
            denied: HashSet::new(),
            expired: HashSet::new(),
            unechoed: None,
            is_halted: false,
            is_running: false,
            over: false,
            log: Vec::new(),
        }
    }

    fn check(&self, holds: bool, rule: &str) {
        assert!(holds, "{rule}\n{}", self.log.join("\n"));
    }

    fn run(&mut self, op: &Op) {
        if self.over {
            return;
        }
        match *op {
            Op::Chat(timeout) => {
                self.chats += 1;
                let id = self.chats;
                self.live.insert(id);
                self.party_of.insert(id, Party::Chat(id));
                self.turn_of.insert(Party::Chat(id), id);
                let deadline = self.now + Duration::from_secs(u64::from(timeout / 8) + 1);
                let deadline = (self.setup.has_short_timeouts && timeout.is_multiple_of(2))
                    .then_some(deadline);
                self.log.push(format!("chat {id}"));
                let input = InputEvent::AutomatedTrigger(String::new());
                self.segments.start(id, input, deadline);
            }
            Op::Trigger => {
                self.triggers += 1;
                self.log.push(format!("trigger {}", self.triggers));
                self.segments.trigger(self.triggers, String::new());
            }
            Op::Cancel(pick) => {
                let live: Vec<TurnId> = self.live.iter().copied().collect();
                if !live.is_empty() {
                    let id = live[usize::from(pick) % live.len()];
                    self.log.push(format!("cancel {id}"));
                    self.stopped.insert(id);
                    self.segments.cancel(id, self.now);
                    self.carry_out(Cause::Stop);
                }
            }
            Op::Harness(pick, choice) => {
                let moves = self.harness.moves();
                if !moves.is_empty() {
                    let chosen = moves[usize::from(pick) % moves.len()];
                    self.log.push(format!("  harness {chosen:?} {choice}"));
                    self.harness.make(chosen, choice);
                }
            }
            Op::Deliver(count) => {
                for _ in 0..count {
                    self.deliver();
                }
            }
            Op::Write => self.write(),
            Op::Answer(pick, denied) => {
                if !self.jobs.is_empty() {
                    let job = usize::from(pick) % self.jobs.len();
                    self.answer(job, denied);
                }
            }
            Op::Pass(millis) => self.pass(Duration::from_millis(millis.into())),
            Op::Settle => self.settle(),
        }
        self.carry_out(Cause::Other);
    }

    /// Hands the client the next message.
    fn deliver(&mut self) {
        let Some(Down { payload, truth }) = self.harness.down.pop_front() else {
            return;
        };
        if self.over {
            return;
        }
        self.log.push(match &payload {
            OutputPayload::TrajectoryStateUpdate(update) => format!(
                "<< {} {:?} {}",
                update.trajectory_id.as_deref().unwrap_or_default(),
                update.state.as_ref().expect("a state"),
                update.error.as_deref().unwrap_or_default()
            ),
            OutputPayload::StepUpdate(step) => format!(
                "<< step {} {truth:?} {}",
                step.step_index.unwrap_or_default(),
                step.text.as_deref().unwrap_or_default()
            ),
            _ => format!("<< {truth:?}"),
        });
        let mut cause = Cause::Other;
        match truth {
            Truth::Echo(party) => {
                self.is_running = true;
                let over = self.party_of.keys().filter(|id| !self.live.contains(id));
                self.over_at_echo.insert(party, over.copied().collect());
                let sent = match party {
                    Party::Chat(id) => Some(Sender::Turn(id)),
                    Party::Trigger(number) => Some(Sender::Trigger(number)),
                    Party::Task(_) => None,
                };
                if sent.is_some() && self.unechoed == sent {
                    self.unechoed = None;
                }
                if matches!(party, Party::Chat(id) if self.stopped.contains(&id)) {
                    cause = Cause::Stop;
                }
            }
            Truth::Reply(number) => {
                for party in &self.harness.replies[number].clone() {
                    self.answered.insert(*party, number);
                    let alone = self.ended_alone.contains(party);
                    self.check(
                        !alone,
                        &format!("{party:?} ended before reply {number}, which is also its"),
                    );
                }
            }
            Truth::MainRunning => self.is_running = true,
            Truth::MainWaiting => self.is_running = false,
            Truth::MainIdle => {
                self.is_running = false;
                self.is_halted = false;
            }
            Truth::Request(_) | Truth::Nothing => {}
        }
        self.segments.receive(payload, self.now);
        self.apply_effects(cause, truth);
        if let Truth::Echo(party) = truth
            && !self.turn_of.contains_key(&party)
        {
            // The open turn took it in.
            let into = self.segments.current;
            self.check(into.is_some(), "an input belongs to no turn");
            self.turn_of.extend(into.map(|id| (party, id)));
        }
        self.start_write();
    }

    fn carry_out(&mut self, cause: Cause) {
        self.apply_effects(cause, Truth::Nothing);
        self.start_write();
    }

    fn apply_effects(&mut self, cause: Cause, truth: Truth) {
        let effects = self.segments.take_effects();
        let halts = effects.iter().any(|e| matches!(e, Effect::Halt(_)));
        if halts && cause == Cause::Stop {
            // It reaches every turn whose message is out.
            let segments = &self.segments;
            let sent = self.live.iter().filter(|id| !segments.is_queued(**id));
            self.in_reach.extend(sent);
        }
        for effect in effects {
            if self.over {
                break;
            }
            self.apply(effect, cause, truth);
        }
    }

    fn apply(&mut self, effect: Effect, cause: Cause, truth: Truth) {
        match effect {
            Effect::Event(..) => {}
            Effect::End(id, outcome) => self.ended(id, outcome),
            Effect::Background(id, origin) => {
                self.log.push(format!("   opens {id} {origin:?}"));
                let Truth::Echo(party) = truth else {
                    panic!(
                        "{id} is the turn of no input ({truth:?})\n{}",
                        self.log.join("\n")
                    );
                };
                self.live.insert(id);
                self.party_of.insert(id, party);
                self.turn_of.insert(party, id);
                if self.is_halted {
                    self.in_reach.insert(id);
                }
            }
            Effect::Withdraw(sender) => {
                self.log.push(format!("   withdraws {sender:?}"));
                let pending = self.writing.take().expect("a write to withdraw");
                assert!(!pending.handed.load(std::sync::atomic::Ordering::Acquire));
                self.unechoed = None;
            }
            Effect::Halt(id) => {
                self.log.push(format!("   halts for {id} ({cause:?})"));
                self.is_halted = true;
                self.outbox.push_back(Up::Halt(cause == Cause::Stop));
            }
            Effect::AbortWork(id) => {
                self.stopped.insert(id);
                self.jobs.retain(|(turn, _)| *turn != Some(id));
            }
            Effect::Answer { turn, refused, .. } => {
                // A stop refuses the request a message is held at.
                let number = match truth {
                    Truth::Request(number) => number,
                    _ => self.harness.held.expect("a message is held").1,
                };
                self.asked(number, turn, refused);
            }
            Effect::SessionOver(kind) => self.check(false, &format!("the session ended: {kind}")),
            Effect::GiveUp(why) => {
                self.log.push(format!("   gives up: {why}"));
                let harness = &self.harness;
                let behind = !harness.moves().is_empty()
                    || !harness.down.is_empty()
                    || !harness.up.is_empty()
                    || self.writing.is_some();
                self.check(behind, "it gave up on a harness that owes nothing");
                self.over = true;
                for id in self.segments.close() {
                    let is_first = self.live.remove(&id);
                    self.check(is_first, "a turn ended twice");
                }
                self.check(self.live.is_empty(), "a turn was left at the session's end");
            }
        }
    }

    fn asked(&mut self, number: usize, turn: Option<TurnId>, refused: Option<&str>) {
        self.log.push(format!(
            "   request {number} of {turn:?} refused: {}",
            refused.is_some()
        ));
        let Asked { kind, parties } = self.harness.asked[number].clone();
        let turns: Vec<TurnId> = parties
            .iter()
            .filter_map(|party| self.turn_of.get(party).copied())
            .collect();
        let stopped = turns.iter().filter(|id| self.stopped.contains(id)).count();
        if let Some(reason) = refused {
            self.check(
                self.is_halted || stopped > 0,
                "a request of a turn nobody stopped was refused",
            );
            self.outbox
                .push_back(Up::Answer(number, Some(reason.to_string())));
            if kind == RequestKind::PreTurn && self.is_held(number) {
                self.unechoed = None;
            }
        } else {
            self.check(
                turns.is_empty() || stopped < turns.len(),
                "a request of a stopped turn was run",
            );
            self.jobs.push((turn, number));
        }
    }

    /// Whether the request is of the chat's message, not of a subagent's.
    fn is_held(&self, number: usize) -> bool {
        self.harness
            .held
            .is_some_and(|(_, request)| request == number)
    }

    fn answer(&mut self, job: usize, denied: bool) {
        let (turn, number) = self.jobs.remove(job);
        let is_pre_turn = self.harness.asked[number].kind == RequestKind::PreTurn;
        let refusal = (is_pre_turn && denied).then(|| format!("no-{number}"));
        self.log
            .push(format!("answer {number} of {turn:?}: {refusal:?}"));
        let note = if is_pre_turn {
            Note::PreTurn {
                denied: refusal.clone(),
            }
        } else {
            Note::None
        };
        if refusal.is_some()
            && self.is_held(number)
            && let Some(turn) = turn
        {
            self.denied.insert(turn);
            self.unechoed = None;
        }
        self.segments.note(turn, note, self.now);
        self.outbox.push_back(Up::Answer(number, refusal));
        self.carry_out(Cause::Other);
    }

    fn ended(&mut self, id: TurnId, outcome: Result<ChatResponse, AntigravityError>) {
        self.log.push(match &outcome {
            Ok(response) => format!(
                "   ends {id} {:?} cancelled: {} shared: {:?}",
                response.text(),
                response.was_cancelled(),
                response.shared_with()
            ),
            Err(error) => format!("   ends {id} {error}"),
        });
        let is_first = self.live.remove(&id);
        self.check(is_first, "a turn ended twice");
        let party = self.party_of[&id];
        let response = match outcome {
            Ok(response) => response,
            Err(_) => {
                let expected = self.denied.contains(&id) || self.expired.contains(&id);
                return self.check(expected, "a turn failed for no reason");
            }
        };
        if response.was_cancelled() {
            let reached = self.stopped_by_caller(id)
                || self.in_reach.contains(&id)
                || self.harness.cut.contains(&party);
            return self.check(reached, "a turn no halt was meant for was cancelled");
        }
        self.check(
            !self.stopped_by_caller(id),
            "a cancelled turn says it was not",
        );
        let text = response.text();
        if response.shared_with().is_empty() {
            self.check(!text.is_empty(), "a turn ended with no answer");
            let number = self.answered.get(&party).copied();
            self.check(
                number.is_some_and(|number| text == format!("r{number}")),
                "a turn did not get the last reply to it",
            );
            let others = self.harness.replies[number.unwrap_or_default()]
                .iter()
                .filter(|other| **other != party)
                .any(|other| {
                    self.turn_of.get(other).is_none_or(|id| {
                        !self.stopped.contains(id) && !self.over_at_echo[&party].contains(id)
                    })
                });
            self.check(!others, "a shared reply does not say so");
            self.ended_alone.insert(party);
        } else if !text.is_empty() {
            let number: usize = text[1..].parse().expect("a reply's number");
            self.check(
                self.harness.replies[number].contains(&party),
                "a turn got a reply to another",
            );
        }
    }

    fn stopped_by_caller(&self, id: TurnId) -> bool {
        self.stopped.contains(&id) && !self.in_reach.contains(&id)
    }

    fn start_write(&mut self) {
        while self.writing.is_none() && !self.over {
            if let Some(up) = self.outbox.pop_front() {
                self.writing = Some(Pending {
                    up,
                    handed: Arc::default(),
                });
            } else if let Some(input) = self.segments.next_input(self.now) {
                let sender = input.sender;
                self.log.push(format!(">> {sender:?}"));
                self.check(
                    self.unechoed.is_none(),
                    "an input went out ahead of an unechoed one",
                );
                self.check(!self.is_halted, "an input went into a halted run");
                self.check(!self.is_running, "an input went into a run");
                self.unechoed = Some(sender);
                self.writing = Some(Pending {
                    up: Up::Input(sender),
                    handed: input.handed,
                });
            } else {
                return;
            }
            if !self.setup.slow_writes {
                self.write();
                self.write();
            }
        }
    }

    /// The write goes on: into the socket, then to its end.
    fn write(&mut self) {
        let Some(pending) = &self.writing else {
            return;
        };
        if !pending
            .handed
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let up = self.writing.take().expect("a write").up;
        if let Up::Input(sender) = up {
            self.segments.written(sender, self.now);
        }
        self.harness.up.push_back(up);
        self.start_write();
    }

    /// Lets time pass, waking the client whenever it asked to be.
    fn pass(&mut self, time: Duration) {
        self.log.push(format!("{time:?} pass"));
        let until = self.now + time;
        while let Some(due) = self.segments.next_deadline().filter(|due| *due <= until) {
            self.now = self.now.max(due);
            for id in self.segments.expired(self.now) {
                self.log.push(format!("timeout {id}"));
                self.stopped.insert(id);
                self.expired.insert(id);
                let error = AntigravityError::protocol("late");
                self.segments.fail(id, error, self.now);
                self.carry_out(Cause::Stop);
            }
            self.segments.tick(self.now);
            self.carry_out(Cause::Other);
            if self.over {
                return;
            }
        }
        self.now = until;
    }

    /// Everything under way comes to its end, in the time it takes a harness
    /// that is well, and every turn has ended by then.
    fn settle(&mut self) {
        let mut waits = 0;
        for _ in 0..5_000 {
            self.carry_out(Cause::Other);
            if self.over {
                return;
            }
            if self.writing.is_some() {
                self.write();
            } else if !self.harness.down.is_empty() {
                self.deliver();
            } else if !self.jobs.is_empty() {
                self.answer(0, false);
            } else if let Some(next) = self.harness.moves().first().copied() {
                self.log.push(format!("  harness {next:?}"));
                self.harness.make(next, 15);
            } else if self.segments.is_quiet() || waits == 3 {
                break;
            } else {
                // A denied message's end that never comes is waited for.
                waits += 1;
                self.pass(SETTLE_TIMEOUT);
            }
        }
        self.check(self.live.is_empty(), "a turn never ended");
        self.check(self.segments.is_quiet(), "the client never came to rest");
    }
}

/// `PROPTEST_CASES`, or as many as take a few seconds.
fn cases() -> u32 {
    let asked = std::env::var("PROPTEST_CASES").ok();
    asked.and_then(|cases| cases.parse().ok()).unwrap_or(20_000)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// What the callers are promised holds however the messages of a session
    /// fall: no input goes out ahead of an unechoed one or into a halted run,
    /// no request of a stopped turn is run and no other is refused, every
    /// turn ends once, a turn is cancelled only when a caller's halt could
    /// reach it, and a reply answers its own caller or says whom else.
    #[test]
    fn test_any_session_keeps_its_promises(
        ops in prop::collection::vec(arb_op(), 1..160),
        has_hooks in any::<bool>(),
        slow_writes in any::<bool>(),
        has_short_timeouts in prop::bool::weighted(0.25),
    ) {
        let mut world = World::new(Setup { has_hooks, slow_writes, has_short_timeouts });
        for op in &ops {
            world.run(op);
        }
        world.settle();
    }
}
