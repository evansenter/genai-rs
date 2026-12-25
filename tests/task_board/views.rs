//! What the view writes, in both styles.

use std::time::Duration;

use tokio::time::advance;

use super::view::{Style, View, columns, line};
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
        assert_eq!(line(&event).lines().count(), 1, "{event:?}");
    }
}

#[test]
fn columns_place_each_task_by_its_state() {
    let board = board_with(&[&[], &[], &[T1, T2], &[]]);
    submit(&board, "ann", T1);
    board.accept(&review(&board, "bob", T1), "").unwrap();
    submit(&board, "worker-with-a-long-name", T2);
    board.claim(&agent("cat"), super::TaskId(4)).unwrap();
    let text = columns(&board.tasks());
    assert_eq!(
        text,
        "\
BLOCKED         READY           CLAIMED         IN REVIEW       DONE
T3 a task                       T4 a task       T2 a task       T1 a task
   after T1,T2                     cat             waiting         by ann
"
    );
    review(&board, "bob", T2);
    let text = columns(&board.tasks());
    assert!(text.lines().all(|row| row.chars().count() < 80));
    assert!(text.contains("   bob"));
    assert!(board.task(T3).is_ok());
}

#[test]
fn columns_are_redrawn_in_place() {
    let board = board_with(&[&[]]);
    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Columns);
    view.catch_up(&board).unwrap();
    view.catch_up(&board).unwrap();
    board.claim(&agent("ann"), T1).unwrap();
    view.catch_up(&board).unwrap();
    let text = shown(out);
    assert_eq!(text.matches("BLOCKED").count(), 2, "nothing new, no redraw");
    assert_eq!(text.matches("\x1b[3A\x1b[J").count(), 1, "{text:?}");
}

#[tokio::test(start_paused = true)]
async fn following_shows_changes_as_they_happen() {
    let board = board_with(&[&[]]);
    let mut out = Vec::new();
    let mut view = View::new(&mut out, Style::Lines);
    tokio::select! {
        ended = view.follow(&board) => panic!("{ended:?}"),
        () = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            board.claim(&agent("ann"), T1).unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        } => {}
    }
    assert!(shown(out).ends_with("ann         claimed, attempt 1\n"));
}

#[test]
fn an_empty_board_shows_nothing() {
    let board = board_with(&[]);
    View::stdout().catch_up(&board).unwrap();
    let mut out = Vec::new();
    View::new(&mut out, Style::Columns)
        .catch_up(&board)
        .unwrap();
    assert!(out.is_empty());
}
