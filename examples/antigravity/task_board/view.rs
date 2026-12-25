//! Shows the board as it changes: columns redrawn in place on a terminal,
//! one line per transition anywhere else, so a CI log keeps the history.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Stdout, Write};

use super::board::{AgentId, Board, Event, EventKind, State, Task};

/// Five columns of this many characters, and the space after each, fit in
/// 80 characters.
const COLUMN: usize = 15;
const HEADINGS: [&str; 5] = ["BLOCKED", "READY", "CLAIMED", "IN REVIEW", "DONE"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Columns,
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
            Style::Columns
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

    /// Shows every change until it is dropped or cannot write. Call
    /// [`View::catch_up`] afterwards for what happened last.
    pub async fn follow(&mut self, board: &Board) -> io::Result<()> {
        loop {
            board.events_after(self.seen).await;
            self.catch_up(board)?;
        }
    }

    /// Shows what has changed since the last call.
    pub fn catch_up(&mut self, board: &Board) -> io::Result<()> {
        let log = board.log();
        let new = &log[self.seen..];
        if new.is_empty() {
            return Ok(());
        }
        match self.style {
            Style::Lines => {
                for event in new {
                    writeln!(self.out, "{}", line(event))?;
                }
            }
            Style::Columns => {
                let drawing = columns(&board.tasks());
                if self.drawn > 0 {
                    // Up to the last drawing's first row, and clear from there.
                    write!(self.out, "\x1b[{}A\x1b[J", self.drawn)?;
                }
                self.out.write_all(drawing.as_bytes())?;
                self.drawn = drawing.lines().count();
            }
        }
        self.seen = log.len();
        self.out.flush()
    }
}

/// One transition as text.
pub fn line(event: &Event) -> String {
    let what = match &event.kind {
        EventKind::Filed { title, deps } if deps.is_empty() => format!("filed: {title}"),
        EventKind::Filed { title, deps } => {
            let deps: Vec<String> = deps.iter().map(ToString::to_string).collect();
            format!("filed: {title} (after {})", deps.join(", "))
        }
        EventKind::Ready => "ready".to_owned(),
        EventKind::Claimed { attempt, .. } => format!("claimed, attempt {attempt}"),
        EventKind::Submitted { .. } => "submitted for review".to_owned(),
        EventKind::Released { reason, .. } => format!("released: {reason}"),
        EventKind::ClaimExpired { holder, .. } => format!("claim by {holder} expired"),
        EventKind::ReviewStarted { .. } => "review started".to_owned(),
        EventKind::ReviewExpired { holder, .. } => format!("review by {holder} expired"),
        EventKind::Accepted { reason, .. } => format!("accepted: {reason}"),
        EventKind::SentBack { notes, .. } => format!("sent back: {notes}"),
        EventKind::Failed { reason } => format!("failed: {reason}"),
    };
    let by = event.by.as_ref().map_or("board", AgentId::as_str);
    let at = event.at.as_secs_f64();
    let text = format!("{at:>6.1}s  {}  {by:<11} {what}", event.task);
    // Agents write some of this, and each transition is one line.
    text.split(['\n', '\r']).collect::<Vec<_>>().join(" ")
}

/// The whole board as text: a heading, then two rows for each task, its name
/// over who has it.
pub fn columns(tasks: &[Task]) -> String {
    let mut cells: [Vec<String>; 5] = Default::default();
    for task in tasks {
        let (column, who) = match &task.state {
            State::Blocked => {
                let deps: Vec<String> = task.deps.iter().map(ToString::to_string).collect();
                (0, format!("after {}", deps.join(",")))
            }
            State::Ready if task.attempts > 0 => (1, format!("tried {}x", task.attempts)),
            State::Ready => (1, String::new()),
            State::Claimed(lease) => (2, lease.holder.to_string()),
            State::InReview { review: None, .. } => (3, "waiting".to_owned()),
            State::InReview {
                review: Some(lease),
                ..
            } => (3, lease.holder.to_string()),
            State::Done { author, .. } => (4, format!("by {author}")),
            State::Failed { .. } => (4, "FAILED".to_owned()),
        };
        cells[column].push(format!("{} {}", task.id, task.title));
        cells[column].push(format!("   {who}"));
    }

    let mut text = String::new();
    push_row(&mut text, HEADINGS);
    let height = cells.iter().map(Vec::len).max().unwrap_or(0);
    for row in 0..height {
        push_row(
            &mut text,
            cells
                .each_ref()
                .map(|column| column.get(row).map_or("", String::as_str)),
        );
    }
    text
}

fn push_row(text: &mut String, cells: [&str; 5]) {
    let mut row = String::new();
    for cell in cells {
        let cell: String = cell
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(COLUMN)
            .collect();
        let _ = write!(row, "{cell:<COLUMN$} ");
    }
    text.push_str(row.trim_end());
    text.push('\n');
}
