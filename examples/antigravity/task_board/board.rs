//! The shared task board: what agents may do to a task, and when.
//!
//! ```text
//!            deps done        claim            submit            accept
//!  Blocked ------------> Ready -----> Claimed --------> InReview -------> Done
//!                          ^             |                 |
//!                          +-------------+-----------------+
//!                 release, lease expiry        send back
//!
//!  A review that is released or expires leaves the task InReview.
//! ```
//!
//! A task that comes back after its last attempt is `Failed` instead of
//! `Ready`, and so is every task that depends on it.
//!
//! Claims and reviews are leases. Taking one returns a [`Ticket`], and every
//! later write shows it. Once the lease is over, for whatever reason, its
//! ticket is refused: an agent that stalled and came back cannot overwrite
//! the work of the one that replaced it.
//!
//! The board is one mutex, held for one operation and never across an
//! `await`. Expired leases are swept at the start of each operation, so no
//! caller ever sees one. Every transition is appended to a log, which
//! [`Board::events_after`] waits on. So is every renewal, so that the log
//! alone shows when each lease had to end.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// Who is acting. The code that serves an agent's tools holds this; it is
/// never something a model passes in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AgentId(Arc<str>);

impl AgentId {
    pub fn new(name: &str) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

/// A task's number, from 1 in the order the tasks were filed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaskId(pub u32);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "T{}", self.0)
    }
}

/// The board's rules that are numbers.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long a claim or a review lasts without a [`Board::renew`].
    pub lease: Duration,
    /// How many tasks may be filed.
    pub tasks: usize,
    /// How many times one task may be claimed.
    pub attempts: u32,
    /// Claims are refused while this many submissions await a verdict, so
    /// that effort goes to finishing work before starting more.
    pub in_review: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            lease: Duration::from_secs(45),
            tasks: 8,
            attempts: 3,
            in_review: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub brief: String,
    pub deps: Vec<TaskId>,
    pub state: State,
    /// How many times the task has been claimed.
    pub attempts: u32,
    /// Every submission so far, the latest last.
    pub submissions: Vec<Submission>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Blocked,
    Ready,
    Claimed(Lease),
    /// Submitted by `author`; `review` is set while a reviewer has it.
    InReview {
        author: AgentId,
        review: Option<Lease>,
    },
    Done {
        author: AgentId,
        reviewer: AgentId,
    },
    Failed {
        reason: String,
    },
}

impl State {
    pub fn name(&self) -> &'static str {
        match self {
            State::Blocked => "blocked",
            State::Ready => "ready",
            State::Claimed(_) => "claimed",
            State::InReview { review: None, .. } => "waiting for review",
            State::InReview {
                review: Some(_), ..
            } => "under review",
            State::Done { .. } => "done",
            State::Failed { .. } => "failed",
        }
    }

    /// The lease on the task, whether to work on it or to review it.
    fn lease(&self) -> Option<&Lease> {
        match self {
            State::Claimed(lease) => Some(lease),
            State::InReview { review, .. } => review.as_ref(),
            State::Blocked | State::Ready | State::Done { .. } | State::Failed { .. } => None,
        }
    }

    fn lease_mut(&mut self) -> Option<&mut Lease> {
        match self {
            State::Claimed(lease) => Some(lease),
            State::InReview { review, .. } => review.as_mut(),
            State::Blocked | State::Ready | State::Done { .. } | State::Failed { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lease {
    pub holder: AgentId,
    pub token: u64,
    pub until: Instant,
}

/// Proof that an agent was given a claim or a review. Only the board makes
/// one, and each carries a token that is never used again.
#[derive(Clone, Debug)]
pub struct Ticket {
    task: TaskId,
    token: u64,
}

impl Ticket {
    pub fn task(&self) -> TaskId {
        self.task
    }

    pub fn token(&self) -> u64 {
        self.token
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Submission {
    pub by: AgentId,
    pub finding: String,
    pub evidence: Vec<Citation>,
    pub verdict: Option<Verdict>,
}

/// A quote from one line of a file, numbered from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Citation {
    pub file: String,
    pub line: usize,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub by: AgentId,
    pub accepted: bool,
    pub notes: String,
}

/// One transition or renewal, as it happened.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Time since the board was made. For an expiry it is when the lease ran
    /// out, not when the board noticed.
    pub at: Duration,
    pub task: TaskId,
    /// Who caused it; `None` when the board itself did.
    pub by: Option<AgentId>,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    Filed {
        title: String,
        deps: Vec<TaskId>,
    },
    Ready,
    Claimed {
        token: u64,
        attempt: u32,
    },
    /// A claim or a review was kept alive. It moves no task.
    Renewed {
        token: u64,
    },
    Submitted {
        token: u64,
        citations: usize,
    },
    Released {
        token: u64,
        reason: String,
    },
    ClaimExpired {
        token: u64,
        holder: AgentId,
    },
    ReviewStarted {
        token: u64,
    },
    ReviewReleased {
        token: u64,
        reason: String,
    },
    ReviewExpired {
        token: u64,
        holder: AgentId,
    },
    Accepted {
        token: u64,
        reason: String,
    },
    SentBack {
        token: u64,
        notes: String,
    },
    Failed {
        reason: String,
    },
}

/// Why the board refused an operation. A refusal changes nothing, and its
/// text is written for the agent that has to act on it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("there is no task {0}")]
    UnknownTask(TaskId),
    #[error("the board is full: it holds at most {0} tasks")]
    BoardFull(usize),
    #[error("{0} has failed, so a task that depends on it could never start")]
    DependencyFailed(TaskId),
    #[error("{task} is {state}; only a task that is {needed} can be taken")]
    NotAvailable {
        task: TaskId,
        state: &'static str,
        needed: &'static str,
    },
    #[error("you already hold {0}; finish it or give it up first")]
    AlreadyHolding(TaskId),
    #[error("{0} submissions are waiting for a verdict; no new claims until one is reviewed")]
    ReviewQueueFull(usize),
    #[error("you wrote this submission for {0}; someone else has to review it")]
    OwnWork(TaskId),
    #[error("you no longer hold {0}: your lease expired, or you already handed it over")]
    StaleTicket(TaskId),
    #[error("what you hold on {task} is a {held}, and this takes a {needed}")]
    WrongTicket {
        task: TaskId,
        held: &'static str,
        needed: &'static str,
    },
    #[error("a finding needs at least one citation")]
    NoEvidence,
}

pub struct Board {
    limits: Limits,
    inner: Mutex<Inner>,
    changed: Notify,
}

impl Board {
    pub fn new(limits: Limits) -> Self {
        let now = Instant::now();
        Self {
            limits,
            inner: Mutex::new(Inner {
                limits,
                started: now,
                now,
                last_token: 0,
                tasks: Vec::new(),
                log: Vec::new(),
            }),
            changed: Notify::new(),
        }
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Adds a task. It can only depend on tasks already on the board, which
    /// is also why dependencies can never form a cycle.
    pub fn file_task(
        &self,
        by: &AgentId,
        title: &str,
        brief: &str,
        deps: &[TaskId],
    ) -> Result<TaskId, Refusal> {
        self.update(|board| {
            if board.tasks.len() >= board.limits.tasks {
                return Err(Refusal::BoardFull(board.limits.tasks));
            }
            for &dep in deps {
                if matches!(board.task(dep)?.state, State::Failed { .. }) {
                    return Err(Refusal::DependencyFailed(dep));
                }
            }
            let id = TaskId(board.tasks.len() as u32 + 1);
            board.tasks.push(Task {
                id,
                title: title.to_owned(),
                brief: brief.to_owned(),
                deps: deps.to_vec(),
                state: State::Blocked,
                attempts: 0,
                submissions: Vec::new(),
            });
            let filed = EventKind::Filed {
                title: title.to_owned(),
                deps: deps.to_vec(),
            };
            board.record(id, Some(by), filed);
            board.unblock();
            Ok(id)
        })
    }

    /// Takes a ready task to work on. Of any number of agents asking for the
    /// same task, exactly one gets it.
    pub fn claim(&self, by: &AgentId, id: TaskId) -> Result<Ticket, Refusal> {
        self.update(|board| {
            let task = board.task(id)?;
            if task.state != State::Ready {
                return Err(Refusal::NotAvailable {
                    task: id,
                    state: task.state.name(),
                    needed: "ready",
                });
            }
            let attempt = task.attempts + 1;
            board.check_free(by)?;
            let in_review = board.in_review();
            if in_review >= board.limits.in_review {
                return Err(Refusal::ReviewQueueFull(in_review));
            }

            let lease = board.lease_to(by);
            let token = lease.token;
            let task = board.known(id);
            task.state = State::Claimed(lease);
            task.attempts = attempt;
            board.record(id, Some(by), EventKind::Claimed { token, attempt });
            Ok(Ticket { task: id, token })
        })
    }

    /// Keeps a claim or a review alive for another [`Limits::lease`].
    pub fn renew(&self, ticket: &Ticket) -> Result<(), Refusal> {
        self.update(|board| {
            let until = board.now + board.limits.lease;
            board.task(ticket.task)?;
            match board.known(ticket.task).state.lease_mut() {
                Some(lease) if lease.token == ticket.token() => {
                    lease.until = until;
                    let (token, holder) = (ticket.token(), lease.holder.clone());
                    board.record(ticket.task, Some(&holder), EventKind::Renewed { token });
                    Ok(())
                }
                _ => Err(Refusal::StaleTicket(ticket.task)),
            }
        })
    }

    /// Hands claimed work over for review.
    pub fn submit(
        &self,
        ticket: &Ticket,
        finding: &str,
        evidence: Vec<Citation>,
    ) -> Result<(), Refusal> {
        self.update(|board| {
            let author = board.claimant(ticket)?;
            if evidence.is_empty() {
                return Err(Refusal::NoEvidence);
            }
            let submitted = EventKind::Submitted {
                token: ticket.token(),
                citations: evidence.len(),
            };
            let task = board.known(ticket.task);
            task.submissions.push(Submission {
                by: author.clone(),
                finding: finding.to_owned(),
                evidence,
                verdict: None,
            });
            task.state = State::InReview {
                author: author.clone(),
                review: None,
            };
            board.record(ticket.task, Some(&author), submitted);
            Ok(())
        })
    }

    /// Gives a claim or a review up. A claim still counts as an attempt; a
    /// submission goes back to waiting for a reviewer.
    pub fn release(&self, ticket: &Ticket, reason: &str) -> Result<(), Refusal> {
        self.update(|board| {
            if let Ok((author, reviewer)) = board.reviewer(ticket) {
                let released = EventKind::ReviewReleased {
                    token: ticket.token(),
                    reason: reason.to_owned(),
                };
                board.record(ticket.task, Some(&reviewer), released);
                board.known(ticket.task).state = State::InReview {
                    author,
                    review: None,
                };
                return Ok(());
            }
            let holder = board.claimant(ticket)?;
            let released = EventKind::Released {
                token: ticket.token(),
                reason: reason.to_owned(),
            };
            board.record(ticket.task, Some(&holder), released);
            board.reopen(ticket.task);
            Ok(())
        })
    }

    /// Takes a submission to review. Its author cannot.
    pub fn begin_review(&self, by: &AgentId, id: TaskId) -> Result<Ticket, Refusal> {
        self.update(|board| {
            let task = board.task(id)?;
            let State::InReview {
                author,
                review: None,
            } = &task.state
            else {
                return Err(Refusal::NotAvailable {
                    task: id,
                    state: task.state.name(),
                    needed: "waiting for review",
                });
            };
            if author == by {
                return Err(Refusal::OwnWork(id));
            }
            let author = author.clone();
            board.check_free(by)?;

            let lease = board.lease_to(by);
            let token = lease.token;
            board.known(id).state = State::InReview {
                author,
                review: Some(lease),
            };
            board.record(id, Some(by), EventKind::ReviewStarted { token });
            Ok(Ticket { task: id, token })
        })
    }

    /// Accepts a submission, which may make other tasks ready.
    pub fn accept(&self, ticket: &Ticket, reason: &str) -> Result<(), Refusal> {
        self.update(|board| {
            let (author, reviewer) = board.close_review(ticket, true, reason)?;
            let accepted = EventKind::Accepted {
                token: ticket.token(),
                reason: reason.to_owned(),
            };
            board.record(ticket.task, Some(&reviewer), accepted);
            board.known(ticket.task).state = State::Done { author, reviewer };
            board.unblock();
            Ok(())
        })
    }

    /// Returns a submission to be reworked. The notes stay with it, for
    /// whoever claims the task next.
    pub fn send_back(&self, ticket: &Ticket, notes: &str) -> Result<(), Refusal> {
        self.update(|board| {
            let (_, reviewer) = board.close_review(ticket, false, notes)?;
            let sent_back = EventKind::SentBack {
                token: ticket.token(),
                notes: notes.to_owned(),
            };
            board.record(ticket.task, Some(&reviewer), sent_back);
            board.reopen(ticket.task);
            Ok(())
        })
    }

    /// One task as it stands.
    pub fn task(&self, id: TaskId) -> Result<Task, Refusal> {
        self.update(|board| board.task(id).cloned())
    }

    /// Every task as it stands, in the order they were filed.
    pub fn tasks(&self) -> Vec<Task> {
        self.current().tasks.clone()
    }

    /// Every event so far.
    pub fn log(&self) -> Vec<Event> {
        self.log_after(0)
    }

    /// The events after the first `seen`, without waiting for any.
    pub fn log_after(&self, seen: usize) -> Vec<Event> {
        self.current().log.iter().skip(seen).cloned().collect()
    }

    /// Waits until the log is longer than `seen`, and returns what follows,
    /// which may be nothing but renewals.
    ///
    /// Start from 0 and add the length of each result to miss nothing. A
    /// lease that runs out while everyone is only waiting still ends the
    /// wait: this wakes up for it.
    pub async fn events_after(&self, seen: usize) -> Vec<Event> {
        loop {
            // Created before the log is read, so a change made in between
            // still wakes it.
            let changed = self.changed.notified();
            let next_expiry = {
                let board = self.current();
                if board.log.len() > seen {
                    return board.log[seen..].to_vec();
                }
                board.leases().map(|lease| lease.until).min()
            };
            match next_expiry {
                Some(at) => tokio::select! {
                    () = changed => {}
                    () = tokio::time::sleep_until(at) => {}
                },
                None => changed.await,
            }
        }
    }

    /// Runs one operation on an up-to-date board.
    fn update<T>(
        &self,
        operation: impl FnOnce(&mut Inner) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let mut board = self.current();
        let before = board.log.len();
        let result = operation(&mut board);
        if board.log.len() > before {
            self.changed.notify_waiters();
        }
        result
    }

    /// Locks the board and ends the leases that have run out.
    fn current(&self) -> MutexGuard<'_, Inner> {
        let mut board = self
            .inner
            .lock()
            .expect("no operation panics while it holds the board");
        board.now = Instant::now();
        if board.expire_leases() {
            self.changed.notify_waiters();
        }
        board
    }
}

struct Inner {
    limits: Limits,
    started: Instant,
    /// When the operation under way began.
    now: Instant,
    last_token: u64,
    tasks: Vec<Task>,
    log: Vec<Event>,
}

impl Inner {
    fn task(&self, id: TaskId) -> Result<&Task, Refusal> {
        self.tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or(Refusal::UnknownTask(id))
    }

    /// A task known to exist, by its place on the board.
    fn known(&mut self, id: TaskId) -> &mut Task {
        &mut self.tasks[id.0 as usize - 1]
    }

    fn record(&mut self, task: TaskId, by: Option<&AgentId>, kind: EventKind) {
        self.log.push(Event {
            at: self.now - self.started,
            task,
            by: by.cloned(),
            kind,
        });
    }

    fn leases(&self) -> impl Iterator<Item = &Lease> {
        self.tasks.iter().filter_map(|task| task.state.lease())
    }

    fn lease_to(&mut self, holder: &AgentId) -> Lease {
        self.last_token += 1;
        Lease {
            holder: holder.clone(),
            token: self.last_token,
            until: self.now + self.limits.lease,
        }
    }

    /// An agent holds one thing at a time, be it a claim or a review.
    fn check_free(&self, agent: &AgentId) -> Result<(), Refusal> {
        let held = self.tasks.iter().find(|task| {
            task.state
                .lease()
                .is_some_and(|lease| lease.holder == *agent)
        });
        match held {
            Some(task) => Err(Refusal::AlreadyHolding(task.id)),
            None => Ok(()),
        }
    }

    fn in_review(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| matches!(task.state, State::InReview { .. }))
            .count()
    }

    /// The agent whose claim this ticket is, if it still is one.
    fn claimant(&self, ticket: &Ticket) -> Result<AgentId, Refusal> {
        match &self.task(ticket.task)?.state {
            State::Claimed(lease) if lease.token == ticket.token() => Ok(lease.holder.clone()),
            state => Err(refused(ticket, state, "review", "claim")),
        }
    }

    /// The author of the submission this ticket is to review, and the
    /// reviewer, if it still is one.
    fn reviewer(&self, ticket: &Ticket) -> Result<(AgentId, AgentId), Refusal> {
        match &self.task(ticket.task)?.state {
            State::InReview {
                author,
                review: Some(lease),
            } if lease.token == ticket.token() => Ok((author.clone(), lease.holder.clone())),
            state => Err(refused(ticket, state, "claim", "review")),
        }
    }

    /// Attaches the verdict of the review this ticket is for, and returns
    /// the submission's author and its reviewer.
    fn close_review(
        &mut self,
        ticket: &Ticket,
        accepted: bool,
        notes: &str,
    ) -> Result<(AgentId, AgentId), Refusal> {
        let (author, reviewer) = self.reviewer(ticket)?;
        if let Some(submission) = self.known(ticket.task).submissions.last_mut() {
            submission.verdict = Some(Verdict {
                by: reviewer.clone(),
                accepted,
                notes: notes.to_owned(),
            });
        }
        Ok((author, reviewer))
    }

    /// Ends every lease that has run out, and says whether there was one.
    /// Each is ended, and logged, as of the moment it ran out.
    fn expire_leases(&mut self) -> bool {
        let now = self.now;
        let mut expired: Vec<(TaskId, Lease)> = self
            .tasks
            .iter()
            .filter_map(|task| Some((task.id, task.state.lease()?.clone())))
            .filter(|(_, lease)| lease.until <= now)
            .collect();
        expired.sort_by_key(|(_, lease)| lease.until);
        let any = !expired.is_empty();
        for (id, lease) in expired {
            self.now = lease.until;
            let (token, holder) = (lease.token, lease.holder);
            if let State::InReview { review, .. } = &mut self.known(id).state {
                // The submission stands; only its reviewer is gone.
                *review = None;
                self.record(id, None, EventKind::ReviewExpired { token, holder });
            } else {
                self.record(id, None, EventKind::ClaimExpired { token, holder });
                self.reopen(id);
            }
        }
        self.now = now;
        any
    }

    /// Offers a task again, or fails it once its attempts are used up.
    fn reopen(&mut self, id: TaskId) {
        let attempts = self.limits.attempts;
        let task = self.known(id);
        if task.attempts < attempts {
            task.state = State::Ready;
        } else {
            self.fail(id, format!("nothing accepted in {attempts} attempts"));
        }
    }

    /// Fails a task and, since they can never start, all that depend on it.
    fn fail(&mut self, id: TaskId, reason: String) {
        self.known(id).state = State::Failed {
            reason: reason.clone(),
        };
        self.record(id, None, EventKind::Failed { reason });
        // Looked up again each time: failing one can fail others on the way.
        while let Some(dependent) = self
            .tasks
            .iter()
            .find(|task| task.state == State::Blocked && task.deps.contains(&id))
            .map(|task| task.id)
        {
            self.fail(dependent, format!("{id} failed"));
        }
    }

    /// Makes ready every blocked task whose dependencies are all done.
    fn unblock(&mut self) {
        let done = |id: &TaskId| {
            self.task(*id)
                .is_ok_and(|task| matches!(task.state, State::Done { .. }))
        };
        let ready: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|task| task.state == State::Blocked && task.deps.iter().all(done))
            .map(|task| task.id)
            .collect();
        for id in ready {
            self.known(id).state = State::Ready;
            self.record(id, None, EventKind::Ready);
        }
    }
}

/// Why a ticket is no good for this: its lease is over, or is for the other
/// kind of work.
fn refused(ticket: &Ticket, state: &State, held: &'static str, needed: &'static str) -> Refusal {
    let task = ticket.task;
    match state.lease() {
        Some(lease) if lease.token == ticket.token() => Refusal::WrongTicket { task, held, needed },
        _ => Refusal::StaleTicket(task),
    }
}
