//! The supervisor: hires an agent when the board has work for one, keeps the
//! leases of those that show signs of life, and stops the run when it costs
//! too much or takes too long.
//!
//! It assigns nothing. It only sees to it that someone is there to take a
//! ready task or a waiting submission. An agent that does not start, or whose
//! session ends or fails, is replaced the same way, by the next one hired. The
//! lead is not: it alone knows the plan, so a run without it has failed.

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use genai_rs::antigravity::{
    AgentBuilder, AgentEvent, AgentTurn, AntigravityAgent, AntigravityError, ToolAction,
    ToolDecision, TurnOrigin,
};

use super::board::{AgentId, Board, EventKind, State};
use super::roles;
use super::tools::{Conclusion, LeadTools, Seat};
use super::view::View;

pub type BoxError = Box<dyn Error + Send + Sync>;

/// What a run may use. Reaching either of the last three ends it as a
/// failure.
#[derive(Clone, Copy, Debug)]
pub struct Ceilings {
    /// How many workers may be at work at once.
    pub workers: usize,
    /// How many reviewers may be at work at once.
    pub reviewers: usize,
    /// How many sessions may be started, so that agents which keep failing
    /// are not replaced for ever.
    pub sessions: usize,
    pub tokens: u64,
    pub time: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Worker,
    Reviewer,
}

/// One agent's cost.
#[derive(Clone, Debug)]
pub struct Bill {
    pub agent: AgentId,
    pub tokens: u64,
    /// Tool calls that were refused, by a policy, a hook or the tool itself.
    pub refused: usize,
}

/// How a run that reached its end went.
#[derive(Debug)]
pub struct Outcome {
    pub conclusion: Conclusion,
    /// How many turns the lead had because of news from the board.
    pub reactions: usize,
}

/// A team at one board. `base` makes the builder each agent starts from: the
/// key, the model and where the harness keeps its files.
pub struct Crew<B, W> {
    board: Arc<Board>,
    logs: PathBuf,
    ceilings: Ceilings,
    base: B,
    view: Mutex<View<W>>,
    bills: Mutex<Vec<Bill>>,
    /// The worker lost to the injected fault, once there is one.
    dropped: OnceLock<AgentId>,
}

impl<B: Fn(&AgentId) -> AgentBuilder, W: Write> Crew<B, W> {
    pub fn new(
        board: Arc<Board>,
        logs: PathBuf,
        ceilings: Ceilings,
        base: B,
        view: View<W>,
    ) -> Self {
        Self {
            board,
            logs,
            ceilings,
            base,
            view: Mutex::new(view),
            bills: Mutex::default(),
            dropped: OnceLock::new(),
        }
    }

    /// What each agent has cost so far, in the order they were hired. It can
    /// be read after a failed run too.
    pub fn bills(&self) -> Vec<Bill> {
        self.ledger().clone()
    }

    /// The worker lost to the injected fault.
    pub fn dropped(&self) -> Option<&AgentId> {
        self.dropped.get()
    }

    /// Runs the investigation until the lead has filed its report. However
    /// this ends, every agent is gone with it: the sessions live in this
    /// future, and dropping an agent kills its process.
    pub async fn run(&self) -> Result<Outcome, BoxError> {
        let time = self.ceilings.time;
        let ended = tokio::time::timeout(time, self.investigate()).await;
        self.view().catch_up(&self.board)?;
        ended.unwrap_or_else(|_| Err(format!("no report within {time:?}").into()))
    }

    async fn investigate(&self) -> Result<Outcome, BoxError> {
        let mut lead = std::pin::pin!(self.lead());
        let mut sessions = FuturesUnordered::new();
        let mut present: Vec<(Job, Arc<Seat>)> = Vec::new();
        let mut hired = Vec::new();
        let mut seen = 0;
        loop {
            while let Some(job) = self.opening(&present) {
                if hired.len() == self.ceilings.sessions {
                    return Err(format!("no report after {} sessions", hired.len()).into());
                }
                hired.push(job);
                let number = hired.iter().filter(|&&other| other == job).count();
                let seat = self.seat(&match job {
                    Job::Worker => format!("worker-{number}"),
                    Job::Reviewer => format!("reviewer-{number}"),
                });
                present.push((job, Arc::clone(&seat)));
                sessions.push(self.session(job, seat));
            }
            tokio::select! {
                outcome = &mut lead => return outcome,
                Some(ended) = sessions.next() => {
                    let left = ended?;
                    present.retain(|(_, seat)| *seat.id() != left);
                }
                events = self.board.events_after(seen) => {
                    seen += events.len();
                    self.view().catch_up(&self.board)?;
                    for event in events {
                        if let EventKind::Failed { reason } = event.kind {
                            return Err(format!("{} failed: {reason}", event.task).into());
                        }
                    }
                }
            }
        }
    }

    /// The next job to hire for: there is work that nobody present is about
    /// to take, and room for one more.
    fn opening(&self, present: &[(Job, Arc<Seat>)]) -> Option<Job> {
        let tasks = self.board.tasks();
        let count = |wanted: fn(&State) -> bool| tasks.iter().filter(|t| wanted(&t.state)).count();
        let ready = count(|state| *state == State::Ready);
        let waiting = count(|state| matches!(state, State::InReview { review: None, .. }));
        let in_review = count(|state| matches!(state, State::InReview { .. }));

        let is_open = |job, work: usize, most: usize| {
            let there = present.iter().filter(|(other, _)| *other == job);
            let looking = there.clone().filter(|(_, seat)| !seat.served()).count();
            work > looking && there.count() < most
        };
        if is_open(Job::Reviewer, waiting, self.ceilings.reviewers) {
            return Some(Job::Reviewer);
        }
        // The board refuses claims while this many await a verdict.
        let claims_open = in_review < self.board.limits().in_review;
        (claims_open && is_open(Job::Worker, ready, self.ceilings.workers)).then_some(Job::Worker)
    }

    /// The lead's one session: a turn to plan, then one of its own for each
    /// piece of news, until it reports.
    async fn lead(&self) -> Result<Outcome, BoxError> {
        let seat = self.seat("lead");
        let tools = LeadTools::new(Arc::clone(&seat));
        let base = (self.base)(seat.id());
        let agent = roles::lead(base, &tools, &self.board, &self.logs)
            .spawn()
            .await?;
        // Before the first turn, so that none of the lead's own is missed.
        let mut own_turns = agent.background_turns();
        let mut turn = agent.start_turn(roles::PLAN);
        let mut reactions = 0;
        loop {
            while let Some(event) = turn.next().await {
                self.note(&seat, &agent, &event)?;
                match event {
                    Ok(AgentEvent::Finished(response)) => {
                        self.say(&format!("         lead: {}", response.text().trim()))?;
                    }
                    Ok(_) => {}
                    // A report that is filed stands, whatever happens next.
                    Err(error) if tools.report().is_some() => {
                        self.say(&format!("lead failed after its report: {}", chain(&error)))?;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            if let Some(conclusion) = tools.report() {
                self.dismiss(&seat, &agent).await?;
                return Ok(Outcome {
                    conclusion,
                    reactions,
                });
            }
            turn = own_turns.next().await.ok_or("the lead's session ended")?;
            if *turn.origin() == TurnOrigin::Trigger {
                reactions += 1;
            }
        }
    }

    /// One worker or reviewer, from hiring to leaving. A session that fails,
    /// at its start, its end or in between, is only this agent's end: what it
    /// held goes back to the board. An error here is the whole run's.
    async fn session(&self, job: Job, seat: Arc<Seat>) -> Result<AgentId, BoxError> {
        let base = (self.base)(seat.id());
        let (builder, message) = match job {
            Job::Worker => (roles::worker(base, &seat, &self.logs), roles::WORK),
            Job::Reviewer => (roles::reviewer(base, &seat, &self.logs), roles::REVIEW),
        };
        let agent = match builder.spawn().await {
            Ok(agent) => agent,
            Err(error) => {
                self.say(&format!("{} did not start: {}", seat.id(), chain(&error)))?;
                return Ok(seat.id().clone());
            }
        };
        let mut turn = agent.start_turn(message);
        let ended = self.attend(&seat, &agent, &mut turn).await?;
        if self.dropped.get() == Some(seat.id()) {
            // No cleanup and no word to the board, as in a crash: dropping
            // the agent kills its process, and only its lease will tell.
            return Ok(seat.id().clone());
        }
        let reason = ended.as_deref().unwrap_or("stopped without finishing");
        if let Some(problem) = &ended {
            self.say(&format!("{} failed: {problem}", seat.id()))?;
        } else {
            self.dismiss(&seat, &agent).await?;
        }
        seat.give_up(reason);
        Ok(seat.id().clone())
    }

    /// Ends the session of an agent that has stopped. What it did is on the
    /// board or in its report by now, so a process that exits badly is said
    /// and takes nothing back.
    async fn dismiss(&self, seat: &Seat, agent: &AntigravityAgent) -> std::io::Result<()> {
        match agent.shutdown().await {
            Ok(()) => Ok(()),
            Err(error) => self.say(&format!("{} exited badly: {}", seat.id(), chain(&error))),
        }
    }

    /// Follows a session's turn to its end, and returns what went wrong with
    /// it. Every event is a sign of life, which keeps the agent's lease.
    async fn attend(
        &self,
        seat: &Seat,
        agent: &AntigravityAgent,
        turn: &mut AgentTurn,
    ) -> Result<Option<String>, BoxError> {
        while let Some(event) = turn.next().await {
            self.note(seat, agent, &event)?;
            seat.keep_alive();
            match event {
                Err(error) => return Ok(Some(chain(&error))),
                Ok(event) if self.is_time_to_drop(seat, &event) => {
                    let _ = self.dropped.set(seat.id().clone());
                    self.say(&format!(
                        "INJECTED FAULT: killing {} while it works on {}",
                        seat.id(),
                        seat.holding().ok_or("the dropped worker held nothing")?
                    ))?;
                    return Ok(None);
                }
                Ok(_) => {}
            }
        }
        Ok(None)
    }

    /// Whether this is the moment for the run's one injected fault: a worker
    /// that was not the first to claim has just read a file for its task.
    fn is_time_to_drop(&self, seat: &Seat, event: &AgentEvent) -> bool {
        let read = matches!(
            event,
            AgentEvent::ToolAction { action, decision: ToolDecision::Allowed, .. }
                if matches!(**action, ToolAction::ViewFile(_) | ToolAction::SearchDirectory(_))
        );
        if !read || self.dropped.get().is_some() {
            return false;
        }
        let log = self.board.log();
        let mut claims = log
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Claimed { .. }));
        let first = claims.next().and_then(|event| event.by.as_ref());
        // Only a worker claims, so this is one.
        claims.any(|event| event.by.as_ref() == Some(seat.id()))
            && first != Some(seat.id())
            && seat.holding().is_some()
    }

    fn seat(&self, name: &str) -> Arc<Seat> {
        let id = AgentId::new(name);
        self.ledger().push(Bill {
            agent: id.clone(),
            tokens: 0,
            refused: 0,
        });
        let seat = Seat::new(id, Arc::clone(&self.board), self.logs.clone());
        Arc::new(seat)
    }

    /// Brings an agent's bill up to date with an event, and fails once the
    /// team has used more than it may.
    fn note(
        &self,
        seat: &Seat,
        agent: &AntigravityAgent,
        event: &Result<AgentEvent, AntigravityError>,
    ) -> Result<(), BoxError> {
        // A call that a policy or the hook denied never reached the tool.
        if let Ok(AgentEvent::ToolAction { decision, .. }) = event
            && decision.is_denied()
        {
            seat.count_refusal();
        }
        let used = agent
            .total_usage()
            .and_then(|usage| usage.total_token_count);
        let mut bills = self.ledger();
        if let Some(bill) = bills.iter_mut().find(|bill| bill.agent == *seat.id()) {
            bill.tokens = used.unwrap_or(bill.tokens);
            bill.refused = seat.refused();
        }
        let total: u64 = bills.iter().map(|bill| bill.tokens).sum();
        if total > self.ceilings.tokens {
            return Err(format!("used {total} tokens, over the ceiling").into());
        }
        Ok(())
    }

    fn say(&self, what: &str) -> std::io::Result<()> {
        self.view().say(&self.board, what)
    }

    fn view(&self) -> MutexGuard<'_, View<W>> {
        self.view.lock().expect("no holder panics")
    }

    fn ledger(&self) -> MutexGuard<'_, Vec<Bill>> {
        self.bills.lock().expect("no holder panics")
    }
}

/// An error and each cause below it.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}
