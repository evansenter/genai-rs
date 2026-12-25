//! Shows the board as it changes: a table redrawn in place on a terminal,
//! one line per transition anywhere else, so a CI log keeps the history.
//!
//! Renewals are in the board's log for the checker. They move no task, so
//! neither style shows them.

use std::io::{self, IsTerminal, Stdout, Write};

use super::board::{AgentId, Board, Event, EventKind, State, Task, TaskId};

/// The longest row, to fit a terminal of 80 characters: one that wrapped
/// would spoil the redraw.
const WIDTH: usize = 79;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Table,
    Lines,
}

pub struct View<W> {
    out: W,
    style: Style,
    /// How many events have been shown.
    seen: usize,
    /// How many rows the last drawing took.
    drawn: usize,
}

impl View<Stdout> {
    pub fn stdout() -> Self {
        let out = io::stdout();
        let style = if out.is_terminal() {
            Style::Table
        } else {
            Style::Lines
        };
        Self::new(out, style)
    }
}

impl<W: Write> View<W> {
    pub fn new(out: W, style: Style) -> Self {
        Self {
            out,
            style,
            seen: 0,
            drawn: 0,
        }
    }

    /// Shows what has changed since the last call.
    pub fn catch_up(&mut self, board: &Board) -> io::Result<()> {
        let new = board.log_after(self.seen);
        self.seen += new.len();
        let lines: Vec<String> = new.iter().filter_map(line).collect();
        if lines.is_empty() {
            return Ok(());
        }
        match self.style {
            Style::Lines => {
                for line in lines {
                    writeln!(self.out, "{line}")?;
                }
            }
            Style::Table => {
                self.clear()?;
                self.draw(board)?;
            }
        }
        self.out.flush()
    }

    /// Prints something that is not on the board, in order with what is.
    pub fn say(&mut self, board: &Board, what: &str) -> io::Result<()> {
        self.catch_up(board)?;
        let what = one_line(what);
        match self.style {
            Style::Lines => writeln!(self.out, "{what}")?,
            // Above the table, which moves down.
            Style::Table => {
                self.clear()?;
                writeln!(self.out, "{what}")?;
                self.draw(board)?;
            }
        }
        self.out.flush()
    }

    /// Goes up to the last drawing's first row, and clears from there.
    fn clear(&mut self) -> io::Result<()> {
        if self.drawn > 0 {
            write!(self.out, "\x1b[{}A\x1b[J", self.drawn)?;
        }
        Ok(())
    }

    fn draw(&mut self, board: &Board) -> io::Result<()> {
        let drawing = table(&board.tasks());
        self.out.write_all(drawing.as_bytes())?;
        self.drawn = drawing.lines().count();
        Ok(())
    }
}

/// Text an agent may have written, with nothing in it that moves the cursor.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// One transition as text, or nothing for a renewal.
pub fn line(event: &Event) -> Option<String> {
    let what = match &event.kind {
        EventKind::Filed { title, deps } if deps.is_empty() => format!("filed: {title}"),
        EventKind::Filed { title, deps } => format!("filed: {title} (after {})", list(deps)),
        EventKind::Ready => "ready".to_owned(),
        EventKind::Claimed { attempt, .. } => format!("claimed, attempt {attempt}"),
        EventKind::Renewed { .. } => return None,
        EventKind::Submitted { .. } => "submitted for review".to_owned(),
        EventKind::Released { reason, .. } => format!("released: {reason}"),
        EventKind::ClaimExpired { holder, .. } => format!("claim by {holder} expired"),
        EventKind::ReviewStarted { .. } => "review started".to_owned(),
        EventKind::ReviewReleased { reason, .. } => format!("review given up: {reason}"),
        EventKind::ReviewExpired { holder, .. } => format!("review by {holder} expired"),
        EventKind::Accepted { reason, .. } => format!("accepted: {reason}"),
        EventKind::SentBack { notes, .. } => format!("sent back: {notes}"),
        EventKind::Failed { reason } => format!("failed: {reason}"),
    };
    let by = event.by.as_ref().map_or("board", AgentId::as_str);
    let at = event.at.as_secs_f64();
    let text = format!("{at:>6.1}s  {}  {by:<11} {what}", event.task);
    Some(one_line(&text))
}

/// The whole board as text: how far along it is, then two rows for each task,
/// its status and title over who has it or why it is stuck.
pub fn table(tasks: &[Task]) -> String {
    let done = tasks
        .iter()
        .filter(|task| matches!(task.state, State::Done { .. }))
        .count();
    let mut text = format!("TASK BOARD: {done} of {} done\n", tasks.len());
    for task in tasks {
        let (status, detail) = status(task);
        push_row(
            &mut text,
            &format!("{:<4}{status:<11}{}", task.id.to_string(), task.title),
        );
        push_row(&mut text, &format!("{:15}{detail}", ""));
    }
    text
}

/// A task's state in a word, and what there is to say about it.
fn status(task: &Task) -> (&'static str, String) {
    match &task.state {
        State::Blocked => ("BLOCKED", format!("until {} done", are(&task.deps))),
        State::Ready if task.attempts == 0 => ("READY", "for anyone to take".to_owned()),
        State::Ready => (
            "READY",
            format!("for another try, after {}", tries(task.attempts)),
        ),
        State::Claimed(lease) => (
            "WORKING",
            format!("{}, attempt {}", lease.holder, task.attempts),
        ),
        State::InReview {
            author,
            review: None,
        } => ("IN REVIEW", format!("by {author}, waiting for a reviewer")),
        State::InReview {
            author,
            review: Some(lease),
        } => (
            "IN REVIEW",
            format!("by {author}, {} is checking it", lease.holder),
        ),
        State::Done { author, reviewer } => {
            ("DONE", format!("by {author}, accepted by {reviewer}"))
        }
        State::Failed { reason } => ("FAILED", reason.clone()),
    }
}

fn list(ids: &[TaskId]) -> String {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    ids.join(", ")
}

fn are(ids: &[TaskId]) -> String {
    let verb = if ids.len() == 1 { "is" } else { "are" };
    format!("{} {verb}", list(ids))
}

fn tries(count: u32) -> String {
    match count {
        1 => "1 attempt".to_owned(),
        _ => format!("{count} attempts"),
    }
}

/// Adds one row, cut to [`WIDTH`] with an ellipsis if it is longer. Agents
/// write some of the text, so nothing in it may move the cursor.
fn push_row(text: &mut String, row: &str) {
    let row: Vec<char> = one_line(row).chars().collect();
    if row.len() > WIDTH {
        text.extend(&row[..WIDTH - 3]);
        text.push_str("...");
    } else {
        text.push_str(row.iter().collect::<String>().trim_end());
    }
    text.push('\n');
}
