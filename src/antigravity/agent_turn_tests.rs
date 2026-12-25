use super::*;
use futures_util::StreamExt;
use tokio::sync::mpsc::unbounded_channel;

type Driver = (UnboundedSender<TurnMessage>, UnboundedReceiver<Command>);

/// Turn 7, and the driver's ends of its channels.
fn turn() -> (AgentTurn, Driver) {
    let (reader, messages) = unbounded_channel();
    let (commands, received) = unbounded_channel();
    (
        AgentTurn::new(7, TurnOrigin::User, commands, messages),
        (reader, received),
    )
}

fn cancelled(commands: &mut UnboundedReceiver<Command>) -> bool {
    matches!(commands.try_recv(), Ok(Command::Cancel(7)))
}

#[test]
fn test_origins_are_read_from_the_sender() {
    let from = |sender: &str| TurnOrigin::from_sender(sender.to_string());
    assert_eq!(from("automated_trigger"), TurnOrigin::Trigger);
    let task = TurnOrigin::Task {
        id: "c0/task-12".to_string(),
    };
    assert_eq!(from("c0/task-12"), task);
    assert!(!task.is_unknown());
    assert_eq!(task.unknown_sender(), None);
    let unknown = from("c0/other-12");
    assert!(unknown.is_unknown());
    assert_eq!(unknown.unknown_sender(), Some("c0/other-12"));
}

#[tokio::test]
async fn test_a_turn_dropped_before_its_end_is_cancelled() {
    let (unread, (_reader, mut commands)) = turn();
    drop(unread);
    assert!(cancelled(&mut commands));

    let (waiting, (_reader, mut commands)) = turn();
    let response = waiting.response();
    drop(response);
    assert!(cancelled(&mut commands), "through its response too");
}

#[tokio::test]
async fn test_a_detached_or_finished_turn_is_not_cancelled() {
    let (detached, (_reader, mut commands)) = turn();
    detached.detach();
    assert!(!cancelled(&mut commands));

    let (mut finished, (reader, mut commands)) = turn();
    reader
        .send(TurnMessage::End(Ok(Box::default())))
        .unwrap_or_else(|_| panic!("the turn listens"));
    assert!(matches!(
        finished.next().await,
        Some(Ok(AgentEvent::Finished(_)))
    ));
    assert!(finished.next().await.is_none());
    // The stream was read out, and the response is still there.
    finished.response().await.expect("the response is kept");
    assert!(!cancelled(&mut commands));
}

#[tokio::test]
async fn test_an_error_ends_the_stream_and_is_not_repeated() {
    let (mut failed, (reader, _commands)) = turn();
    reader
        .send(TurnMessage::End(Err(AntigravityError::protocol("bad 51"))))
        .unwrap_or_else(|_| panic!("the turn listens"));
    let error = failed.next().await.expect("the error").expect_err("failed");
    assert!(error.to_string().contains("bad 51"));
    assert!(failed.next().await.is_none());
    let again = failed.response().await.expect_err("it failed");
    assert!(again.to_string().contains("already yielded"), "{again}");
}

#[tokio::test]
async fn test_a_turn_whose_agent_is_gone_says_so() {
    let (orphan, driver) = turn();
    drop(driver);
    let error = orphan.response().await.expect_err("nobody runs it");
    assert!(
        matches!(error, AntigravityError::ConnectionClosed { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn test_background_turns_not_read_run_on() {
    let (subscriber, turns) = unbounded_channel();
    let (undelivered, (_reader, mut commands)) = turn();
    subscriber.send(undelivered).expect("the stream listens");
    drop(BackgroundTurns::new(turns));
    assert!(!cancelled(&mut commands));
}
