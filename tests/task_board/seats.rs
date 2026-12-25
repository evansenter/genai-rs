//! The tools a seat at the board gives its agent, called as the harness
//! calls them.

use std::path::PathBuf;
use std::sync::Arc;

use genai_rs::ToolService;
use serde_json::{Value, json};

use super::board::Board;
use super::tools::{ReviewerTools, Seat};
use super::*;

/// The task that a new reviewer is given, or why there is none.
async fn taken(board: &Arc<Board>, reviewer: &str) -> Result<Value, String> {
    let seat = Seat::new(agent(reviewer), Arc::clone(board), PathBuf::new());
    let tools = ReviewerTools(Arc::new(seat)).tools();
    let take = tools
        .iter()
        .find(|tool| tool.declaration().name() == "take_submission")
        .unwrap();
    let answer = take.call(json!({})).await;
    answer
        .map(|given| given["task"].clone())
        .map_err(|error| format!("{error:?}"))
}

#[tokio::test]
async fn a_reviewer_is_given_the_oldest_submission_first() {
    let board = Arc::new(board_with(&[&[], &[], &[]]));
    submit(&board, "ann", T2);
    submit(&board, "bob", T1);
    assert_eq!(taken(&board, "cat").await, Ok(json!(2)));
    assert_eq!(taken(&board, "dan").await, Ok(json!(1)));
    let none = taken(&board, "eve").await.unwrap_err();
    assert!(none.contains("no submission is waiting"), "{none}");
}

/// Work that was sent back and done again waits from its new submission on.
#[tokio::test]
async fn a_second_try_waits_behind_what_was_submitted_before_it() {
    let board = Arc::new(board_with(&[&[], &[]]));
    submit(&board, "ann", T1);
    let ticket = review(&board, "cat", T1);
    submit(&board, "bob", T2);
    board.send_back(&ticket, "it leaves out the wait").unwrap();
    submit(&board, "ann", T1);
    assert_eq!(taken(&board, "dan").await, Ok(json!(2)));
}
