//! What the view writes, in both styles.

use std::time::Duration;

use tokio::time::advance;

use super::board::{Board, Limits, TaskId};
use super::view::{Style, View, line, table};
use super::{T1, T2, T3, agent, board_with, review, submit};

fn shown(view: Vec<u8>) -> String {
    String::from_utf8(view).unwrap()
}

#[tokio::test(start_paused = true)]
async fn lines_show_each_transition_once() {
    let board = board_with(&[&[], &[T1]]);
    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Lines);
    view.catch_up(&board).unwrap();
    board.claim(&agent("ann"), T1).unwrap();
    advance(Duration::from_secs(45)).await;
    view.catch_up(&board).unwrap();
    view.catch_up(&board).unwrap();
    submit(&board, "bob", T1);
    board
        .send_back(&review(&board, "cat", T1), "why?\nand when?")
        .unwrap();
    view.catch_up(&board).unwrap();
    assert_eq!(
        shown(out),
        "   0.0s  T1  lead        filed: a task
   0.0s  T1  board       ready
   0.0s  T2  lead        filed: a task (after T1)
   0.0s  T1  ann         claimed, attempt 1
  45.0s  T1  board       claim by ann expired
  45.0s  T1  bob         claimed, attempt 2
  45.0s  T1  bob         submitted for review
  45.0s  T1  cat         review started
  45.0s  T1  cat         sent back: why? and when?
"
    );
}

#[test]
fn every_kind_of_event_is_one_line() {
    use super::board::{Event, EventKind};
    let text = || "two\r\nlines".to_owned();
    let (token, holder) = (1, agent("ann"));
    let kinds = [
        EventKind::Released {
            token,
            reason: text(),
        },
        EventKind::ReviewReleased {
            token,
            reason: text(),
        },
        EventKind::ReviewExpired { token, holder },
        EventKind::Accepted {
            token,
            reason: text(),
        },
        EventKind::Failed { reason: text() },
    ];
    for kind in kinds {
        let event = Event {
            at: Duration::ZERO,
            task: T1,
            by: None,
            kind,
        };
        assert_eq!(line(&event).unwrap().lines().count(), 1, "{event:?}");
    }
}

/// Every state a task can be in, as someone who has not seen the board before
/// meets it.
#[test]
fn the_table_says_where_each_task_is_and_why() {
    let lead = agent("lead");
    let board = Board::new(Limits {
        attempts: 1,
        ..Limits::default()
    });
    let file = |title: &str, deps: &[TaskId]| board.file_task(&lead, title, "", deps).unwrap();
    file("Investigate payments errors", &[]);
    file("Investigate inventory audit", &[]);
    file("Investigate the gateway's 504s", &[]);
    file("Compare the deploys with the first failure", &[]);
    file("Check what the rollback changed", &[]);
    file("Name the root cause", &[T1, T2]);
    file("Say what the rollback proves", &[TaskId(5)]);
    submit(&board, "worker-1", T1);
    board.accept(&review(&board, "reviewer-1", T1), "").unwrap();
    submit(&board, "worker-1", T2);
    review(&board, "reviewer-2", T2);
    let claim = board.claim(&agent("worker-3"), TaskId(5)).unwrap();
    board.release(&claim, "no idea").unwrap();
    board.claim(&agent("worker-2"), T3).unwrap();
    assert_eq!(
        table(&board.tasks()),
        "\
TASK BOARD: 1 of 7 done
T1  DONE       Investigate payments errors
               by worker-1, accepted by reviewer-1
T2  IN REVIEW  Investigate inventory audit
               by worker-1, reviewer-2 is checking it
T3  WORKING    Investigate the gateway's 504s
               worker-2, attempt 1
T4  READY      Compare the deploys with the first failure
               for anyone to take
T5  FAILED     Check what the rollback changed
               nothing accepted in 1 attempts
T6  BLOCKED    Name the root cause
               until T1, T2 are done
T7  FAILED     Say what the rollback proves
               T5 failed
"
    );
}

#[test]
fn the_table_tells_a_second_try_and_an_unread_submission() {
    let board = board_with(&[&[], &[], &[T1]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    board.release(&claim, "no idea").unwrap();
    submit(&board, "ann", T2);
    let text = table(&board.tasks());
    for row in [
        "for another try, after 1 attempt\n",
        "by ann, waiting for a reviewer\n",
        "until T1 is done\n",
    ] {
        assert!(text.contains(row), "{row}: {text}");
    }
}

#[test]
fn a_row_too_long_for_the_terminal_is_visibly_cut() {
    let board = Board::new(Limits::default());
    let lead = agent("lead");
    let fits = "x".repeat(79 - 15);
    let long = format!("two\x1b[2J\nlines {fits}");
    board.file_task(&lead, &fits, "", &[]).unwrap();
    board.file_task(&lead, &long, "", &[]).unwrap();
    let text = table(&board.tasks());
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|row| row.chars().count() < 80), "{text}");
    assert!(rows[1].ends_with(&fits));
    assert!(rows[3].contains("two [2J lines xxx") && rows[3].ends_with("x..."));
}

#[test]
fn the_table_is_redrawn_in_place() {
    let board = board_with(&[&[]]);
    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Table);
    view.catch_up(&board).unwrap();
    view.catch_up(&board).unwrap();
    let claim = board.claim(&agent("ann"), T1).unwrap();
    view.catch_up(&board).unwrap();
    board.renew(&claim).unwrap();
    view.catch_up(&board).unwrap();
    let text = shown(out);
    assert_eq!(
        text.matches("TASK BOARD").count(),
        2,
        "nothing new to see, no redraw"
    );
    assert_eq!(text.matches("\x1b[3A\x1b[J").count(), 1, "{text:?}");
}

/// They are in the log for the checker, and there can be hundreds.
#[test]
fn renewals_are_not_shown() {
    let board = board_with(&[&[]]);
    let claim = board.claim(&agent("ann"), T1).unwrap();
    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Lines);
    view.catch_up(&board).unwrap();
    board.renew(&claim).unwrap();
    view.catch_up(&board).unwrap();
    board.renew(&claim).unwrap();
    board.release(&claim, "no idea").unwrap();
    view.catch_up(&board).unwrap();
    let text = shown(out);
    assert_eq!(text.lines().count(), 4, "{text}");
    assert!(text.ends_with("ann         released: no idea\n"), "{text}");
}

/// What the example says beside the board keeps its place among the events,
/// and on a terminal stays above the table.
#[test]
fn a_remark_comes_after_what_happened_before_it() {
    let board = board_with(&[&[]]);
    let mut out = Vec::new();
    View::new(&mut out, Style::Lines)
        .say(&board, "hello\nthere")
        .unwrap();
    let text = shown(out);
    assert!(text.ends_with("ready\nhello there\n"), "{text}");

    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Table);
    view.catch_up(&board).unwrap();
    view.say(&board, "hello").unwrap();
    view.say(&board, "again").unwrap();
    let text = shown(out);
    let drawing = table(&board.tasks());
    let up = format!("\x1b[{}A\x1b[J", drawing.lines().count());
    assert_eq!(
        text,
        format!("{drawing}{up}hello\n{drawing}{up}again\n{drawing}")
    );
}

#[test]
fn an_empty_board_shows_nothing() {
    let board = board_with(&[]);
    View::stdout().catch_up(&board).unwrap();
    let mut out = Vec::new();
    View::new(&mut out, Style::Table).catch_up(&board).unwrap();
    assert!(out.is_empty());
}
