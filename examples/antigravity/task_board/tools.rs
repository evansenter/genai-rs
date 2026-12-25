//! The board as each role's tools.
//!
//! Every session has a [`Seat`] of its own, and its tools act for that seat:
//! which agent is calling, and what it holds, is known here and is never an
//! argument. A model can neither act as another agent nor use its claim.
//!
//! A tool that is refused returns an error the model can act on. Quotes are
//! looked up in the logs before the board sees them.

use std::error::Error;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use genai_rs::{CallableFunction, FunctionDeclaration, FunctionError, FunctionFuture, ToolService};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::board::{
    AgentId, Board, Citation, EventKind, Refusal, State, Submission, Task, TaskId, Ticket,
};
use super::checks::{IncidentReport, check_citation};

/// What a tool returns: a result, or why not, for the model to read.
type Answer = Result<Value, Box<dyn Error + Send + Sync>>;

/// Where one agent sits at the board: who it is and what it holds.
pub struct Seat {
    id: AgentId,
    board: Arc<Board>,
    logs: PathBuf,
    held: Mutex<Option<Held>>,
    /// Whether it was ever given a claim or a review.
    served: Mutex<bool>,
    refused: AtomicUsize,
}

struct Held {
    ticket: Ticket,
    renewed: Instant,
}

impl Seat {
    pub fn new(id: AgentId, board: Arc<Board>, logs: PathBuf) -> Self {
        Self {
            id,
            board,
            logs,
            held: Mutex::new(None),
            served: Mutex::new(false),
            refused: AtomicUsize::new(0),
        }
    }

    pub fn id(&self) -> &AgentId {
        &self.id
    }

    /// How many of its tool calls were refused.
    pub fn refused(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }

    /// Counts a call that was refused, whether here or before it got here.
    pub fn count_refusal(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether it has been given anything to do yet.
    pub fn served(&self) -> bool {
        *self.served.lock().expect("no holder panics")
    }

    /// The task it holds, if its lease still stands. Asking renews it.
    pub fn holding(&self) -> Option<TaskId> {
        let mut held = self.held();
        let current = held.as_mut()?;
        if self.board.renew(&current.ticket).is_err() {
            *held = None;
            return None;
        }
        current.renewed = Instant::now();
        Some(current.ticket.task())
    }

    /// Renews what it holds, for a sign of life. Signs come many a second,
    /// so most do nothing.
    pub fn keep_alive(&self) {
        let every = self.board.limits().lease / 9;
        let due = self
            .held()
            .as_ref()
            .is_some_and(|held| held.renewed.elapsed() >= every);
        if due {
            self.holding();
        }
    }

    /// Hands back what it holds, if anything, and returns the task.
    pub fn give_up(&self, reason: &str) -> Option<TaskId> {
        let ticket = self.held().take()?.ticket;
        self.board.release(&ticket, reason).ok()?;
        Some(ticket.task())
    }

    fn held(&self) -> MutexGuard<'_, Option<Held>> {
        self.held.lock().expect("no holder panics")
    }

    fn sit(&self, ticket: Ticket) {
        *self.served.lock().expect("no holder panics") = true;
        *self.held() = Some(Held {
            ticket,
            renewed: Instant::now(),
        });
    }

    /// Ends what it holds with one of the board's operations. A refusal
    /// keeps it, unless the lease is what is gone.
    fn finish(&self, operation: impl FnOnce(&Ticket) -> Result<(), Refusal>) -> Answer {
        let mut held = self.held();
        let ticket = &held.as_ref().ok_or("you hold nothing right now")?.ticket;
        let result = operation(ticket);
        if matches!(result, Ok(()) | Err(Refusal::StaleTicket(_))) {
            *held = None;
        }
        result?;
        Ok(json!({"done": true}))
    }

    /// The citations, once each quote was found where it is said to be.
    fn checked(&self, evidence: Vec<Quote>) -> Result<Vec<Citation>, String> {
        let mut wrong = Vec::new();
        let mut citations = Vec::new();
        for Quote { file, line, quote } in evidence {
            let citation = Citation { file, line, quote };
            match check_citation(&self.logs, &citation) {
                Ok(()) => citations.push(citation),
                Err(problem) => wrong.push(problem),
            }
        }
        if !wrong.is_empty() {
            return Err(wrong.join("; "));
        }
        if citations.is_empty() {
            return Err("give at least one line as evidence".to_owned());
        }
        Ok(citations)
    }
}

/// One function for the model: its declaration, and what it does.
struct Tool {
    seat: Arc<Seat>,
    declaration: FunctionDeclaration,
    run: Box<dyn Fn(Value) -> Answer + Send + Sync>,
}

impl CallableFunction for Tool {
    fn declaration(&self) -> FunctionDeclaration {
        self.declaration.clone()
    }

    fn call(&self, args: Value) -> FunctionFuture<'_> {
        Box::pin(async move {
            (self.run)(args).map_err(|error| {
                self.seat.count_refusal();
                FunctionError::ExecutionError(error)
            })
        })
    }
}

/// A tool of `seat`'s. Every parameter is required.
fn tool<S: Send + Sync + 'static, A: DeserializeOwned + 'static>(
    seat: &Arc<Seat>,
    state: &Arc<S>,
    name: &str,
    description: &str,
    parameters: &[(&str, Value)],
    run: fn(&S, A) -> Answer,
) -> Arc<dyn CallableFunction> {
    let mut declaration = FunctionDeclaration::builder(name)
        .with_description(description)
        .with_required(parameters.iter().map(|(name, _)| (*name).into()).collect());
    for (name, schema) in parameters {
        declaration = declaration.add_parameter(*name, schema.clone());
    }
    let state = Arc::clone(state);
    Arc::new(Tool {
        seat: Arc::clone(seat),
        declaration: declaration.build(),
        run: Box::new(move |args| run(&state, serde_json::from_value(args)?)),
    })
}

fn text(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn task_number(description: &str) -> Value {
    json!({"type": "integer", "description": description})
}

fn quotes() -> Value {
    json!({
        "type": "array",
        "description": "The log lines that show it. Each quote is checked against the file.",
        "items": {
            "type": "object",
            "properties": {
                "file": text("The file's name, without a directory"),
                "line": {"type": "integer", "description": "The line's number, from 1"},
                "quote": text("The whole line, copied exactly")
            },
            "required": ["file", "line", "quote"]
        }
    })
}

#[derive(Deserialize)]
struct Nothing {}

#[derive(Deserialize)]
struct Quote {
    file: String,
    line: usize,
    quote: String,
}

/// A worker's tools.
pub struct WorkerTools(pub Arc<Seat>);

#[derive(Deserialize)]
struct Which {
    task: u32,
}

#[derive(Deserialize)]
struct Finding {
    finding: String,
    evidence: Vec<Quote>,
}

#[derive(Deserialize)]
struct Reason {
    reason: String,
}

impl ToolService for WorkerTools {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        let seat = &self.0;
        vec![
            tool(
                seat,
                seat,
                "list_tasks",
                "Lists every task on the board and its state.",
                &[],
                |seat, Nothing {}| Ok(json!(overview(&seat.board.tasks()))),
            ),
            tool(
                seat,
                seat,
                "claim_task",
                "Claims a ready task for you alone, and returns its brief, what the tasks it \
                 depends on found, and what reviewers said about earlier tries at it.",
                &[("task", task_number("The task's number"))],
                |seat: &Seat, Which { task }| {
                    seat.sit(seat.board.claim(&seat.id, TaskId(task))?);
                    assignment(&seat.board, TaskId(task))
                },
            ),
            tool(
                seat,
                seat,
                "submit_finding",
                "Hands your finding on the task you hold over for review.",
                &[
                    ("finding", text("What the task asked for, answered in full")),
                    ("evidence", quotes()),
                ],
                |seat: &Seat, Finding { finding, evidence }| {
                    let evidence = seat.checked(evidence)?;
                    seat.finish(|ticket| seat.board.submit(ticket, &finding, evidence))
                },
            ),
            tool(
                seat,
                seat,
                "release_task",
                "Gives the task you hold back, for someone else to try.",
                &[("reason", text("Why you cannot finish it"))],
                |seat: &Seat, Reason { reason }| {
                    seat.finish(|ticket| seat.board.release(ticket, &reason))
                },
            ),
        ]
    }
}

/// A reviewer's tools.
pub struct ReviewerTools(pub Arc<Seat>);

#[derive(Deserialize)]
struct Judgement {
    reason: String,
    evidence: Vec<Quote>,
}

impl ToolService for ReviewerTools {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        let seat = &self.0;
        let lines = || ("evidence", quotes());
        vec![
            tool(
                seat,
                seat,
                "take_submission",
                "Gives you the oldest submission that is waiting for a review.",
                &[],
                |seat: &Seat, Nothing {}| {
                    let taken = submitted(&seat.board)
                        .into_iter()
                        .find_map(|id| seat.board.begin_review(&seat.id, id).ok());
                    let ticket = taken.ok_or("no submission is waiting for you")?;
                    let id = ticket.task();
                    seat.sit(ticket);
                    submission(&seat.board, id)
                },
            ),
            tool(
                seat,
                seat,
                "accept_finding",
                "Accepts the submission you hold.",
                &[
                    ("reason", text("Why the finding holds, in a sentence")),
                    lines(),
                ],
                |seat: &Seat, judgement: Judgement| {
                    let reason = judgement.stated(seat)?;
                    seat.finish(|ticket| seat.board.accept(ticket, &reason))
                },
            ),
            tool(
                seat,
                seat,
                "send_back",
                "Returns the submission you hold to be done again.",
                &[
                    ("reason", text("What is wrong or missing, for the next try")),
                    lines(),
                ],
                |seat: &Seat, judgement: Judgement| {
                    let notes = judgement.stated(seat)?;
                    seat.finish(|ticket| seat.board.send_back(ticket, &notes))
                },
            ),
        ]
    }
}

impl Judgement {
    /// The reason and the lines it rests on, once they were looked up.
    fn stated(self, seat: &Seat) -> Result<String, String> {
        let lines: Vec<String> = seat.checked(self.evidence)?.iter().map(place).collect();
        Ok(format!("{} [{}]", self.reason.trim(), lines.join(", ")))
    }
}

/// The lead's tools, and the report it files with them. Clones share it.
#[derive(Clone)]
pub struct LeadTools {
    seat: Arc<Seat>,
    report: Arc<Mutex<Option<Conclusion>>>,
}

/// The lead's report, and why it says so.
#[derive(Clone, Debug, Deserialize)]
pub struct Conclusion {
    #[serde(flatten)]
    pub report: IncidentReport,
    pub explanation: String,
}

#[derive(Deserialize)]
struct Plan {
    title: String,
    brief: String,
    depends_on: Vec<u32>,
}

impl LeadTools {
    pub fn new(seat: Arc<Seat>) -> Self {
        Self {
            seat,
            report: Arc::default(),
        }
    }

    pub fn report(&self) -> Option<Conclusion> {
        self.report.lock().expect("no holder panics").clone()
    }

    /// Whether the next move is the lead's: nothing it filed is unfinished,
    /// and it has not reported.
    pub fn owes_a_move(&self) -> bool {
        self.report().is_none() && open(&self.seat.board.tasks()).is_empty()
    }
}

impl ToolService for LeadTools {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        let (lead, seat) = (&Arc::new(self.clone()), &self.seat);
        let numbers = json!({
            "type": "array",
            "items": {"type": "integer"},
            "description": "The numbers of the tasks whose findings it needs, or none"
        });
        vec![
            tool(
                seat,
                seat,
                "file_task",
                "Puts a task on the board, and returns its number.",
                &[
                    ("title", text("A few words")),
                    (
                        "brief",
                        text("What to find out and what the finding has to state"),
                    ),
                    ("depends_on", numbers),
                ],
                |seat: &Seat, plan: Plan| {
                    let deps: Vec<TaskId> = plan.depends_on.into_iter().map(TaskId).collect();
                    let id = seat
                        .board
                        .file_task(&seat.id, &plan.title, &plan.brief, &deps)?;
                    Ok(json!({"task": id.0}))
                },
            ),
            tool(
                seat,
                seat,
                "read_board",
                "Shows every task, its state and its accepted finding.",
                &[],
                |seat: &Seat, Nothing {}| Ok(json!(overview(&seat.board.tasks()))),
            ),
            tool(
                seat,
                lead,
                "report_incident",
                "Files the final report and ends the investigation. Refused while a task is open.",
                &[
                    (
                        "root_service",
                        text("The service whose change caused the outage, as the logs name it"),
                    ),
                    ("deploy_id", text("The id of the deploy that shipped it")),
                    (
                        "first_failure_at",
                        text(
                            "When the first checkout that failed because of it was answered: an \
                             RFC 3339 UTC timestamp with milliseconds, as logged",
                        ),
                    ),
                    (
                        "explanation",
                        text("How the change led to the failures, in two or three sentences"),
                    ),
                ],
                |lead: &LeadTools, conclusion: Conclusion| {
                    let tasks = lead.seat.board.tasks();
                    let open = open(&tasks);
                    if tasks.is_empty() || !open.is_empty() {
                        return Err(format!(
                            "not yet: {} of {} tasks are done. End your turn; you will hear of \
                             each finding",
                            tasks.len() - open.len(),
                            tasks.len()
                        )
                        .into());
                    }
                    *lead.report.lock().expect("no holder panics") = Some(conclusion);
                    Ok(json!({"filed": true}))
                },
            ),
        ]
    }
}

/// Every task that was submitted, the one whose latest submission is oldest
/// first. Some may be reviewed by now.
fn submitted(board: &Board) -> Vec<TaskId> {
    let mut order = Vec::new();
    for event in board.log() {
        if let EventKind::Submitted { .. } = event.kind {
            order.retain(|&id| id != event.task);
            order.push(event.task);
        }
    }
    order
}

fn open(tasks: &[Task]) -> Vec<TaskId> {
    let unfinished = |task: &&Task| !matches!(task.state, State::Done { .. });
    tasks
        .iter()
        .filter(unfinished)
        .map(|task| task.id)
        .collect()
}

/// The finding a reviewer accepted, if the task has one.
pub fn accepted(task: &Task) -> Option<&Submission> {
    let is_accepted = |s: &&Submission| s.verdict.as_ref().is_some_and(|v| v.accepted);
    task.submissions.iter().find(is_accepted)
}

fn overview(tasks: &[Task]) -> Vec<Value> {
    tasks
        .iter()
        .map(|task| {
            json!({
                "task": task.id.0,
                "title": task.title,
                "state": task.state.name(),
                "depends_on": numbers(&task.deps),
                "accepted": accepted(task).map(finding),
            })
        })
        .collect()
}

fn numbers(ids: &[TaskId]) -> Vec<u32> {
    ids.iter().map(|id| id.0).collect()
}

/// What a worker needs to know to do a task.
fn assignment(board: &Board, id: TaskId) -> Answer {
    let task = board.task(id)?;
    let mut depends_on = Vec::new();
    for &dep in &task.deps {
        let dep = board.task(dep)?;
        depends_on.push(json!({
            "task": dep.id.0,
            "title": dep.title,
            "accepted": accepted(&dep).map(finding),
        }));
    }
    let earlier: Vec<Value> = task.submissions.iter().map(finding).collect();
    Ok(json!({
        "task": id.0,
        "title": task.title,
        "brief": task.brief,
        "depends_on": depends_on,
        "earlier_tries": earlier,
    }))
}

/// What a reviewer needs to know to judge the latest submission.
fn submission(board: &Board, id: TaskId) -> Answer {
    let task = board.task(id)?;
    let latest = task.submissions.last().ok_or("nothing was submitted")?;
    Ok(json!({
        "task": id.0,
        "title": task.title,
        "brief": task.brief,
        "submission": finding(latest),
    }))
}

fn finding(submission: &Submission) -> Value {
    let evidence: Vec<String> = submission
        .evidence
        .iter()
        .map(|citation| format!("{}: {}", place(citation), citation.quote))
        .collect();
    json!({
        "finding": submission.finding,
        "evidence": evidence,
        "reviewer": submission.verdict.as_ref().map(|verdict| &verdict.notes),
    })
}

fn place(citation: &Citation) -> String {
    format!("{}:{}", citation.file, citation.line)
}
