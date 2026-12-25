//! Random sessions against the simulated harness of `model_tests.rs`.
//!
//! [`World`] puts the driver's part between that harness and [`Segments`],
//! with every message, write, answer and clock step at a random moment, and
//! checks after each one what the turns' callers are promised.

use proptest::prelude::*;

use super::*;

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
    has_stop_hook: bool,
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
            harness: Harness::new(setup.has_hooks, setup.has_stop_hook),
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
            Truth::MainWaiting(_) => self.is_running = false,
            Truth::MainIdle => {
                self.is_running = false;
                self.is_halted = false;
            }
            Truth::Request(_) | Truth::WorkerIdle(_) | Truth::Nothing => {}
        }
        self.segments.receive(payload, self.now);
        self.apply_effects(cause, truth);
        if let Truth::MainWaiting(rest) | Truth::WorkerIdle(rest) = truth {
            self.check_rested(rest);
        }
        if self.harness.dropped.is_some() && self.harness.down.is_empty() {
            self.log
                .push("the harness closes the connection".to_string());
            self.close();
        }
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

    /// A turn with its answer, and no subagent of its own at work or to be
    /// heard of, does not outlast the main trajectory's coming to rest.
    fn check_rested(&self, rest: usize) {
        for party in &self.harness.rests[rest] {
            let held = self
                .turn_of
                .get(party)
                .filter(|id| self.party_of[id] == *party)
                .filter(|id| self.live.contains(id) && !self.stopped.contains(id));
            self.check(held.is_none(), "an answered turn is held");
        }
    }

    /// The session is over: whoever still waits hears so.
    fn close(&mut self) {
        if std::mem::replace(&mut self.over, true) {
            return;
        }
        for id in self.segments.close() {
            let is_first = self.live.remove(&id);
            self.check(is_first, "a turn ended twice");
        }
        self.check(self.live.is_empty(), "a turn was left at the session's end");
    }

    /// Refuses the requests of the jobs picked, as the driver does.
    fn refuse_jobs(&mut self, is_stopped: impl Fn(Option<TurnId>) -> bool) {
        let (refused, kept) = std::mem::take(&mut self.jobs)
            .into_iter()
            .partition(|(turn, _)| is_stopped(*turn));
        self.jobs = kept;
        let refused: Vec<(Option<TurnId>, usize)> = refused;
        for (turn, number) in refused {
            self.log
                .push(format!("   gives up request {number} of {turn:?}"));
            if self.is_held(number) {
                self.unechoed = None;
            }
            self.outbox
                .push_back(Up::Answer(number, Some(REFUSED.to_string())));
        }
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
            Effect::Reply { turn, response, .. } => self.ended(turn, Ok(response)),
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
                self.refuse_jobs(|_| true);
                self.outbox.push_back(Up::Halt(cause == Cause::Stop));
            }
            Effect::AbortWork(id) => {
                self.stopped.insert(id);
                self.refuse_jobs(|turn| turn == Some(id));
            }
            Effect::Answer { turn, refused, .. } => {
                let Truth::Request(number) = truth else {
                    panic!("an answer to no request\n{}", self.log.join("\n"));
                };
                self.asked(number, turn, refused);
            }
            Effect::SessionOver(kind) => {
                self.log.push(format!("   ends the session: {kind}"));
                let is_dropped = self.harness.dropped.is_some();
                self.check(is_dropped, "the client ended a session that went on");
                self.close();
            }
            Effect::GiveUp(why) => {
                self.log.push(format!("   gives up: {why}"));
                let harness = &self.harness;
                let behind = !harness.moves().is_empty()
                    || !harness.down.is_empty()
                    || !harness.up.is_empty()
                    || self.writing.is_some();
                self.check(behind, "it gave up on a harness that owes nothing");
                self.close();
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
        let kind = self.harness.asked[number].kind;
        let refusal = match kind {
            RequestKind::PreTurn => denied.then(|| format!("no-{number}")),
            RequestKind::Stop => denied.then(|| GO_ON.to_string()),
            RequestKind::Tool => None,
        };
        self.log
            .push(format!("answer {number} of {turn:?}: {refusal:?}"));
        let note = match kind {
            RequestKind::PreTurn => Note::PreTurn {
                denied: refusal.clone(),
            },
            RequestKind::Stop if denied => Note::GoesOn,
            RequestKind::Stop | RequestKind::Tool => Note::None,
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
                let is_lost = self.harness.dropped.is_some();
                let expected = self.denied.contains(&id) || self.expired.contains(&id) || is_lost;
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
        self.check(
            self.harness.dropped != Some(party),
            "a message the harness dropped was a success",
        );
        self.check(
            !text.is_empty() || !matches!(party, Party::Chat(_)),
            "a chat ended with no answer",
        );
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
    /// turn ends once, an answered one by the next rest, a turn is cancelled
    /// only when a caller's halt could reach it, a reply answers its own
    /// caller or says whom else, and only a harness that drops an input ends
    /// the session.
    #[test]
    fn test_any_session_keeps_its_promises(
        ops in prop::collection::vec(arb_op(), 1..160),
        has_hooks in any::<bool>(),
        has_stop_hook in any::<bool>(),
        slow_writes in any::<bool>(),
        has_short_timeouts in prop::bool::weighted(0.25),
    ) {
        let mut world = World::new(Setup { has_hooks, has_stop_hook, slow_writes, has_short_timeouts });
        for op in &ops {
            world.run(op);
        }
        world.settle();
    }
}
