//! What a run has to prove, checked without trusting the agents or the board.
//!
//! - [`check_report`] compares the lead's report with the answer key. The key
//!   is here because the agents can read `fixture/` and nothing beside it.
//! - [`check_citation`] looks a quote up in the file it names, and wants
//!   enough of the line to mean something.
//! - [`replay`] rebuilds the whole run from the event log and stops at the
//!   first event the rules do not allow. It takes the log's types from
//!   `board.rs` and none of its logic: a rule broken there is caught here
//!   instead of being repeated. Renewals are in the log, so that includes a
//!   lease that ended too early, too late or never. What a log cannot show
//!   is a call the board should not have refused.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use super::board::{AgentId, Citation, Event, EventKind, Limits, TaskId};

/// The service whose change caused the outage.
const ROOT_SERVICE: &str = "inventory";
/// The deploy that shipped the change.
const ROOT_DEPLOY: &str = "d-2291";
/// When the gateway answered the first checkout that failed because of it. A
/// checkout that failed earlier had another cause.
const FIRST_FAILURE: &str = "2026-11-17T14:00:10.060Z";
/// Each service logs the same failure a few milliseconds apart. Much more
/// would accept the end of the slow reservation that came before it, which is
/// not a failure.
const TOLERANCE_MS: i64 = 100;
/// The shortest quote that counts, unless it is a whole line. A log line's
/// time and level are shorter, and say nothing by themselves.
const MIN_QUOTE: usize = 32;

/// The lead's conclusion.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct IncidentReport {
    /// The service whose change caused the outage.
    pub root_service: String,
    /// The id of the deploy that shipped it.
    pub deploy_id: String,
    /// When the first checkout that failed because of it was answered, as an
    /// RFC 3339 timestamp.
    pub first_failure_at: String,
}

/// Says everything that is wrong with a report.
pub fn check_report(report: &IncidentReport) -> Result<(), String> {
    let mut wrong = Vec::new();
    if !report.root_service.eq_ignore_ascii_case(ROOT_SERVICE) {
        wrong.push(format!("the root cause is not in {}", report.root_service));
    }
    if report.deploy_id != ROOT_DEPLOY {
        wrong.push(format!("deploy {} did not cause it", report.deploy_id));
    }
    let expected: jiff::Timestamp = FIRST_FAILURE.parse().expect("the key is a timestamp");
    match report.first_failure_at.parse::<jiff::Timestamp>() {
        Ok(at) if (at.as_millisecond() - expected.as_millisecond()).abs() <= TOLERANCE_MS => {}
        Ok(at) => wrong.push(format!("the first failure was not at {at}")),
        Err(error) => wrong.push(format!("the first failure is not a timestamp: {error}")),
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("; "))
    }
}

/// Checks that a citation's quote is on the line it names, in a file directly
/// inside `dir`, and is the whole line or a good part of it. The error tells
/// the agent how to correct it.
pub fn check_citation(dir: &Path, citation: &Citation) -> Result<(), String> {
    let Citation { file, line, quote } = citation;
    let quote = quote.trim();
    if Path::new(file).file_name() != Some(file.as_ref()) {
        return Err(format!("{file:?} is not a plain file name"));
    }
    if quote.is_empty() {
        return Err(format!("the quote from {file}:{line} is empty"));
    }
    let text =
        fs::read_to_string(dir.join(file)).map_err(|e| format!("cannot read {file}: {e}"))?;
    let actual = line
        .checked_sub(1)
        .and_then(|index| text.lines().nth(index))
        .ok_or_else(|| format!("{file} has no line {line}"))?;
    if !actual.contains(quote) {
        return Err(format!(
            "{file}:{line} does not say that; it reads: {actual}"
        ));
    }
    if quote != actual.trim() && quote.chars().count() < MIN_QUOTE {
        return Err(format!(
            "the quote from {file}:{line} is too short to show anything; \
             give the whole line, or at least {MIN_QUOTE} characters of it"
        ));
    }
    Ok(())
}

/// Where the log broke the rules.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("event {index}: {problem}")]
pub struct Violation {
    /// The offending event's place in the log, or the log's length when the
    /// problem is what is missing from its end.
    pub index: usize,
    pub problem: String,
}

/// What a legal log adds up to.
#[derive(Debug, Default)]
pub struct Replay {
    pub tasks: BTreeMap<TaskId, History>,
    /// The most claims held at one moment, counting only those that were
    /// submitted or released. The holder of one that expired may have been
    /// dead all along, and one still open may yet expire.
    pub peak_claims: usize,
    /// Time spent holding claims and reviews, summed over all agents. As for
    /// `peak_claims`, only those their holder ended count.
    pub busy: Duration,
    pub send_backs: usize,
}

/// One task's story.
#[derive(Debug)]
pub struct History {
    pub stage: Stage,
    pub deps: Vec<TaskId>,
    pub filed_at: Duration,
    pub accepted_at: Option<Duration>,
    pub attempts: u32,
    /// Who lost a claim on it by letting the lease expire.
    pub lost_by: BTreeSet<AgentId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    Blocked,
    Ready,
    Claimed(Hold),
    /// Submitted by the agent named.
    Waiting(AgentId),
    Reviewing {
        author: AgentId,
        hold: Hold,
    },
    Done {
        author: AgentId,
        reviewer: AgentId,
    },
    /// Came back after its last attempt; its failure has to be logged next.
    Spent,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    by: AgentId,
    token: u64,
    since: Duration,
    /// When the lease runs out, unless it is renewed.
    until: Duration,
    /// The place in the log of the event that began it.
    opened: usize,
}

impl Replay {
    pub fn all_done(&self) -> bool {
        !self.tasks.is_empty()
            && self
                .tasks
                .values()
                .all(|task| matches!(task.stage, Stage::Done { .. }))
    }

    /// Whether `agent` let a claim expire on a task, and every such task was
    /// then finished by someone else.
    pub fn recovered_from(&self, agent: &AgentId) -> bool {
        let mut lost = self
            .tasks
            .values()
            .filter(|task| task.lost_by.contains(agent))
            .peekable();
        lost.peek().is_some()
            && lost.all(|task| matches!(&task.stage, Stage::Done { author, .. } if author != agent))
    }
}

/// Replays a log under the rules, and fails at the first event they forbid.
///
/// A lease has to end exactly when it runs out, and until it has, nothing
/// later may happen. A log that stops while one is held is legal.
pub fn replay(log: &[Event], limits: &Limits) -> Result<Replay, Violation> {
    let mut replayer = Replayer {
        limits,
        state: Replay::default(),
        last_token: 0,
        last_at: Duration::ZERO,
        index: 0,
        worked: Vec::new(),
    };
    for (index, event) in log.iter().enumerate() {
        replayer.index = index;
        replayer
            .apply(event)
            .map_err(|problem| Violation { index, problem })?;
    }
    replayer.state.peak_claims = replayer.peak_claims();
    match replayer.owed().first() {
        None => Ok(replayer.state),
        Some((task, owed)) => Err(Violation {
            index: log.len(),
            problem: format!("the log ends before {task} {owed}"),
        }),
    }
}

/// A transition only the board can make, and has to make at once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owed {
    Ready,
    Failure,
}

impl std::fmt::Display for Owed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Owed::Ready => "became ready",
            Owed::Failure => "failed",
        })
    }
}

struct Replayer<'a> {
    limits: &'a Limits,
    state: Replay,
    last_token: u64,
    last_at: Duration,
    /// The place in the log of the event being applied.
    index: usize,
    /// The claims whose holder ended them: the events that began and ended
    /// each.
    worked: Vec<(usize, usize)>,
}

fn ensure(holds: bool, problem: impl FnOnce() -> String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(problem()) }
}

/// Whether a lease that expired at `at` had run out. One that should have
/// ended earlier was already caught.
fn ran_out(id: TaskId, at: Duration, hold: &Hold) -> Result<(), String> {
    ensure(at >= hold.until, || {
        format!("the lease on {id} expired early")
    })
}

impl Replayer<'_> {
    fn apply(&mut self, event: &Event) -> Result<(), String> {
        let Event {
            at,
            task: id,
            by,
            kind,
        } = event;
        let (at, id) = (*at, *id);
        ensure(at >= self.last_at, || {
            "the log goes back in time".to_owned()
        })?;
        self.last_at = at;
        // At the very moment a lease runs out, the board may still be ending
        // others, but no agent gets anything done before it has.
        for (held, hold) in self.holds() {
            let over = hold.until < at || (hold.until == at && by.is_some());
            ensure(!over, || {
                format!("the lease on {held} should have ended at {:?}", hold.until)
            })?;
        }

        // What the board owes comes before anything else may happen.
        let owed = self.owed();
        let pays = match kind {
            EventKind::Ready => Some((id, Owed::Ready)),
            EventKind::Failed { .. } => Some((id, Owed::Failure)),
            _ => None,
        };
        match (pays, owed.first()) {
            (Some(payment), _) => {
                ensure(owed.contains(&payment), || {
                    format!("{id} {} for no reason", payment.1)
                })?;
                ensure(by.is_none(), || {
                    format!("an agent moved {id} for the board")
                })?;
                self.history(id)?.stage = match payment.1 {
                    Owed::Ready => Stage::Ready,
                    Owed::Failure => Stage::Failed,
                };
                return Ok(());
            }
            (None, Some((other, owed))) => {
                return Err(format!("{id} moved before {other} {owed}"));
            }
            (None, None) => {}
        }

        // An expiry names the holder; everything else names who did it.
        let agent = match (kind, by) {
            (
                EventKind::ClaimExpired { holder, .. } | EventKind::ReviewExpired { holder, .. },
                None,
            ) => holder,
            (EventKind::ClaimExpired { .. } | EventKind::ReviewExpired { .. }, Some(by)) => {
                return Err(format!("{by} expired a lease on {id}"));
            }
            (_, Some(by)) => by,
            (_, None) => return Err(format!("nobody is named for a move of {id}")),
        };

        match kind {
            EventKind::Filed { deps, .. } => self.filed(id, at, deps),
            EventKind::Claimed { token, attempt } => self.claimed(id, at, agent, *token, *attempt),
            EventKind::Renewed { token } => self.renewed(id, at, agent, *token),
            EventKind::Submitted { token, citations } => {
                self.finish_claim(id, at, agent, *token)?;
                ensure(*citations > 0, || {
                    format!("{agent} submitted {id} without evidence")
                })?;
                self.history(id)?.stage = Stage::Waiting(agent.clone());
                Ok(())
            }
            EventKind::Released { token, .. } => {
                self.finish_claim(id, at, agent, *token)?;
                self.comes_back(id)
            }
            EventKind::ClaimExpired { token, .. } => {
                let hold = self.end_claim(id, agent, *token)?;
                ran_out(id, at, &hold)?;
                self.history(id)?.lost_by.insert(agent.clone());
                self.comes_back(id)
            }
            EventKind::ReviewStarted { token } => self.review_started(id, at, agent, *token),
            EventKind::ReviewExpired { token, .. } => {
                let (author, hold) = self.end_review(id, agent, *token)?;
                ran_out(id, at, &hold)?;
                self.history(id)?.stage = Stage::Waiting(author);
                Ok(())
            }
            EventKind::ReviewReleased { token, .. } => {
                let author = self.finish_review(id, at, agent, *token)?;
                self.history(id)?.stage = Stage::Waiting(author);
                Ok(())
            }
            EventKind::Accepted { token, .. } => {
                let author = self.finish_review(id, at, agent, *token)?;
                let task = self.history(id)?;
                task.accepted_at = Some(at);
                task.stage = Stage::Done {
                    author,
                    reviewer: agent.clone(),
                };
                Ok(())
            }
            EventKind::SentBack { token, .. } => {
                self.finish_review(id, at, agent, *token)?;
                self.state.send_backs += 1;
                self.comes_back(id)
            }
            EventKind::Ready | EventKind::Failed { .. } => Ok(()), // Handled above.
        }
    }

    fn filed(&mut self, id: TaskId, at: Duration, deps: &[TaskId]) -> Result<(), String> {
        let tasks = &mut self.state.tasks;
        ensure(id.0 as usize == tasks.len() + 1, || {
            format!("{id} was filed out of order")
        })?;
        ensure(tasks.len() < self.limits.tasks, || {
            format!("{id} is one task too many")
        })?;
        for dep in deps {
            let known = tasks.get(dep).map(|task| &task.stage);
            ensure(known.is_some_and(|stage| *stage != Stage::Failed), || {
                format!("{id} depends on {dep}, which is unknown or failed")
            })?;
        }
        tasks.insert(
            id,
            History {
                stage: Stage::Blocked,
                deps: deps.to_vec(),
                filed_at: at,
                accepted_at: None,
                attempts: 0,
                lost_by: BTreeSet::new(),
            },
        );
        Ok(())
    }

    fn claimed(
        &mut self,
        id: TaskId,
        at: Duration,
        by: &AgentId,
        token: u64,
        attempt: u32,
    ) -> Result<(), String> {
        let hold = self.new_hold(by, token, at)?;
        let in_review =
            self.count(|stage| matches!(stage, Stage::Waiting(_) | Stage::Reviewing { .. }));
        ensure(in_review < self.limits.in_review, || {
            format!("{by} claimed {id} with {in_review} submissions in review")
        })?;
        let max = self.limits.attempts;
        let task = self.history(id)?;
        ensure(task.stage == Stage::Ready, || {
            format!("{by} claimed {id}, which was not ready")
        })?;
        task.attempts += 1;
        ensure(task.attempts == attempt && attempt <= max, || {
            format!("{by} claimed {id} as attempt {attempt}")
        })?;
        task.stage = Stage::Claimed(hold);
        Ok(())
    }

    /// Moves the end of the lease that `by` holds under `token`.
    fn renewed(
        &mut self,
        id: TaskId,
        at: Duration,
        by: &AgentId,
        token: u64,
    ) -> Result<(), String> {
        let until = at + self.limits.lease;
        match &mut self.history(id)?.stage {
            Stage::Claimed(hold) | Stage::Reviewing { hold, .. }
                if hold.by == *by && hold.token == token =>
            {
                hold.until = until;
                Ok(())
            }
            _ => Err(format!("{by} renewed #{token} on {id} without holding it")),
        }
    }

    fn review_started(
        &mut self,
        id: TaskId,
        at: Duration,
        by: &AgentId,
        token: u64,
    ) -> Result<(), String> {
        let hold = self.new_hold(by, token, at)?;
        let task = self.history(id)?;
        let Stage::Waiting(author) = &task.stage else {
            return Err(format!("{by} reviewed {id}, which was not waiting for it"));
        };
        ensure(author != by, || {
            format!("{by} reviewed its own work on {id}")
        })?;
        let author = author.clone();
        task.stage = Stage::Reviewing { author, hold };
        Ok(())
    }

    /// Ends a claim at its holder's own doing, which shows it was working.
    fn finish_claim(
        &mut self,
        id: TaskId,
        at: Duration,
        by: &AgentId,
        token: u64,
    ) -> Result<(), String> {
        let hold = self.end_claim(id, by, token)?;
        self.worked.push((hold.opened, self.index));
        self.state.busy += at - hold.since;
        Ok(())
    }

    /// Ends a review at its holder's own doing, and returns the submission's
    /// author.
    fn finish_review(
        &mut self,
        id: TaskId,
        at: Duration,
        by: &AgentId,
        token: u64,
    ) -> Result<AgentId, String> {
        let (author, hold) = self.end_review(id, by, token)?;
        self.state.busy += at - hold.since;
        Ok(author)
    }

    /// Ends the claim that `by` holds under `token`, and returns it.
    fn end_claim(&mut self, id: TaskId, by: &AgentId, token: u64) -> Result<Hold, String> {
        match &self.history(id)?.stage {
            Stage::Claimed(hold) if hold.by == *by && hold.token == token => Ok(hold.clone()),
            _ => Err(format!(
                "{by} used claim #{token} on {id} without holding it"
            )),
        }
    }

    /// Ends the review that `by` holds under `token`, and returns the
    /// submission's author and the review.
    fn end_review(
        &mut self,
        id: TaskId,
        by: &AgentId,
        token: u64,
    ) -> Result<(AgentId, Hold), String> {
        match &self.history(id)?.stage {
            Stage::Reviewing { author, hold } if hold.by == *by && hold.token == token => {
                Ok((author.clone(), hold.clone()))
            }
            _ => Err(format!(
                "{by} used review #{token} on {id} without holding it"
            )),
        }
    }

    fn new_hold(&mut self, by: &AgentId, token: u64, since: Duration) -> Result<Hold, String> {
        ensure(token > self.last_token, || {
            format!("token #{token} was reused")
        })?;
        self.last_token = token;
        ensure(self.holds().all(|(_, hold)| hold.by != *by), || {
            format!("{by} held two things at once")
        })?;
        Ok(Hold {
            by: by.clone(),
            token,
            since,
            until: since + self.limits.lease,
            opened: self.index,
        })
    }

    /// Every claim and review held now.
    fn holds(&self) -> impl Iterator<Item = (TaskId, &Hold)> {
        self.state
            .tasks
            .iter()
            .filter_map(|(id, task)| match &task.stage {
                Stage::Claimed(hold) | Stage::Reviewing { hold, .. } => Some((*id, hold)),
                Stage::Blocked
                | Stage::Ready
                | Stage::Waiting(_)
                | Stage::Done { .. }
                | Stage::Spent
                | Stage::Failed => None,
            })
    }

    fn peak_claims(&self) -> usize {
        // The number held only ever grows when a claim begins.
        let held_at = |event| {
            let held = |(began, ended): &&(usize, usize)| (*began..*ended).contains(&event);
            self.worked.iter().filter(held).count()
        };
        let began = self.worked.iter().map(|(began, _)| held_at(*began));
        began.max().unwrap_or(0)
    }

    fn comes_back(&mut self, id: TaskId) -> Result<(), String> {
        let max = self.limits.attempts;
        let task = self.history(id)?;
        task.stage = if task.attempts < max {
            Stage::Ready
        } else {
            Stage::Spent
        };
        Ok(())
    }

    fn owed(&self) -> Vec<(TaskId, Owed)> {
        let tasks = &self.state.tasks;
        let owed_to = |task: &History| {
            let stages = || task.deps.iter().map(|dep| &tasks[dep].stage);
            match task.stage {
                Stage::Spent => Some(Owed::Failure),
                Stage::Blocked if stages().any(|stage| *stage == Stage::Failed) => {
                    Some(Owed::Failure)
                }
                Stage::Blocked if stages().all(|stage| matches!(stage, Stage::Done { .. })) => {
                    Some(Owed::Ready)
                }
                _ => None,
            }
        };
        tasks
            .iter()
            .filter_map(|(id, task)| Some((*id, owed_to(task)?)))
            .collect()
    }

    fn count(&self, matches: impl Fn(&Stage) -> bool) -> usize {
        self.state
            .tasks
            .values()
            .filter(|task| matches(&task.stage))
            .count()
    }

    fn history(&mut self, id: TaskId) -> Result<&mut History, String> {
        self.state
            .tasks
            .get_mut(&id)
            .ok_or_else(|| format!("{id} was never filed"))
    }
}
