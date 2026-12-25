//! The caller's side of a turn: reading it, cancelling it, and learning
//! what started it.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::Stream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::driver::{Command, TurnId, TurnMessage};
use super::{AgentEvent, AntigravityError, ChatResponse};
use crate::errors::ErrorChain;

/// What started a turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TurnOrigin {
    /// A message this client sent, with
    /// [`chat`](super::AntigravityAgent::chat) or
    /// [`start_turn`](super::AntigravityAgent::start_turn).
    User,
    /// A [trigger](super::triggers)'s message.
    Trigger,
    /// A timer the agent set, or a background command of its own that
    /// ended.
    Task {
        /// The harness's name for the task, `<conversation id>/task-<n>`.
        id: String,
    },
    /// A sender this crate does not recognize.
    Unknown {
        /// The sender as the harness named it.
        sender: String,
    },
}

impl TurnOrigin {
    /// Reads the `sender=` of a message the harness passed to the model.
    pub(super) fn from_sender(sender: String) -> Self {
        if sender == "automated_trigger" {
            Self::Trigger
        } else if sender
            .rsplit_once('/')
            .is_some_and(|(_, task)| task.starts_with("task-"))
        {
            Self::Task { id: sender }
        } else {
            tracing::warn!("An unknown sender '{sender}' started an agent turn.");
            Self::Unknown { sender }
        }
    }

    /// Check if this is an unknown origin.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Returns the unrecognized sender if this is an unknown origin.
    #[must_use]
    pub fn unknown_sender(&self) -> Option<&str> {
        match self {
            Self::Unknown { sender } => Some(sender),
            Self::User | Self::Trigger | Self::Task { .. } => None,
        }
    }
}

/// One turn of the agent, under way.
///
/// It is a [`Stream`] of [`AgentEvent`]s that ends after
/// [`AgentEvent::Finished`], or after the error that failed the turn.
/// [`response`](Self::response) waits for the end instead. The turn makes
/// progress whether or not it is read; what it reports waits here.
///
/// Dropping it before the end cancels the turn, as
/// [`cancel`](Self::cancel) does. [`detach`](Self::detach) lets the turn
/// run on unread.
///
/// ```rust,no_run
/// use futures_util::StreamExt;
/// use genai_rs::antigravity::{AgentEvent, AntigravityAgent};
///
/// # async fn run(agent: AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
/// let mut turn = agent.start_turn("Summarize src/lib.rs");
/// while let Some(event) = turn.next().await {
///     if let AgentEvent::TextDelta { text, .. } = event? {
///         print!("{text}");
///     }
/// }
/// println!("\n{:?}", turn.response().await?.usage());
/// # Ok(())
/// # }
/// ```
#[must_use = "dropping a turn cancels it; use `detach` to let it run"]
pub struct AgentTurn {
    origin: TurnOrigin,
    cancel: CancelHandle,
    messages: UnboundedReceiver<TurnMessage>,
    /// Reported before anything the driver sends: a prompt that could not
    /// be sent at all.
    refused: Option<AntigravityError>,
    /// The turn is over and its outcome was read.
    over: bool,
    /// The outcome, kept for `response()` after the stream was read out.
    response: Option<Box<ChatResponse>>,
}

impl std::fmt::Debug for AgentTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentTurn")
            .field("id", &self.cancel.turn)
            .field("origin", &self.origin)
            .field("over", &self.over)
            .finish_non_exhaustive()
    }
}

impl AgentTurn {
    pub(super) const fn new(
        turn: TurnId,
        origin: TurnOrigin,
        commands: UnboundedSender<Command>,
        messages: UnboundedReceiver<TurnMessage>,
    ) -> Self {
        Self {
            origin,
            cancel: CancelHandle { turn, commands },
            messages,
            refused: None,
            over: false,
            response: None,
        }
    }

    /// The turn of a message that could not be sent.
    pub(super) fn refused(mut self, error: AntigravityError) -> Self {
        self.refused = Some(error);
        self
    }

    /// What started the turn.
    #[must_use]
    pub const fn origin(&self) -> &TurnOrigin {
        &self.origin
    }

    /// Waits for the turn to end and returns its response. Events not read
    /// from the stream yet are skipped.
    ///
    /// Dropping the returned future cancels the turn, as dropping the turn
    /// does.
    ///
    /// # Errors
    ///
    /// The error that failed the turn, as for
    /// [`chat`](super::AntigravityAgent::chat). If the stream has yielded
    /// that error already, an [`AntigravityError::Protocol`] says so.
    pub async fn response(mut self) -> Result<ChatResponse, AntigravityError> {
        if let Some(response) = self.response.take() {
            return Ok(*response);
        }
        while let Some(event) = std::future::poll_fn(|cx| self.poll_event(cx)).await {
            if let AgentEvent::Finished(response) = event? {
                return Ok(*response);
            }
        }
        Err(AntigravityError::protocol(
            "the turn failed, and its stream has already yielded the error",
        ))
    }

    /// Cancels the turn. It then ends with a response of what it had
    /// produced, whose
    /// [`was_cancelled`](ChatResponse::was_cancelled) is true. See
    /// [`CancelHandle`].
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A handle that cancels this turn from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// Lets the turn run to its end unread. Its tools and hooks still run,
    /// and its turn timeout still bounds it.
    ///
    /// Nothing reports how it ends: an error it fails with, or one that kept
    /// its message from being sent at all (an empty prompt), is logged with
    /// `warn!`, not returned.
    pub fn detach(mut self) {
        let mut failed = self.refused.take();
        // What it reports from here on, the driver finds unread.
        self.messages.close();
        while let Ok(message) = self.messages.try_recv() {
            if let TurnMessage::End(Err(error)) = message {
                failed = Some(error);
            }
        }
        if let Some(error) = failed
            && !self.over
        {
            tracing::warn!(
                "Agent turn {}, which was detached, failed: {}",
                self.cancel.turn,
                ErrorChain(&error)
            );
        }
        self.over = true;
    }

    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<AgentEvent, AntigravityError>>> {
        if self.over {
            return Poll::Ready(None);
        }
        if let Some(error) = self.refused.take() {
            self.over = true;
            return Poll::Ready(Some(Err(error)));
        }
        let message = match self.messages.poll_recv(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(message) => message,
        };
        Poll::Ready(Some(match message {
            Some(TurnMessage::Event(event)) => Ok(event),
            Some(TurnMessage::End(outcome)) => {
                self.over = true;
                outcome.map(|response| {
                    self.response = Some(response.clone());
                    AgentEvent::Finished(response)
                })
            }
            None => {
                self.over = true;
                Err(agent_gone())
            }
        }))
    }
}

impl Stream for AgentTurn {
    type Item = Result<AgentEvent, AntigravityError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.poll_event(cx)
    }
}

impl Drop for AgentTurn {
    fn drop(&mut self) {
        if !self.over {
            self.cancel.cancel();
        }
    }
}

/// The error of a call on an agent that no longer runs.
pub(super) fn agent_gone() -> AntigravityError {
    AntigravityError::ConnectionClosed {
        message: "the agent was shut down or dropped".to_string(),
        stderr: String::new(),
    }
}

/// Cancels one turn, from anywhere. Obtain it with
/// [`AgentTurn::cancel_handle`]; cheap to clone.
///
/// A cancel belongs to its turn. Before the turn's message is sent, it drops
/// the message. While the turn runs, it stops it. Once the turn is over, it
/// does nothing, whatever the agent is doing by then.
///
/// Stopping a turn aborts the custom tools running for it, refuses the calls
/// it and its subagents still make, however late, and halts the harness. A
/// message already on its way cannot be taken back: it is halted as the
/// harness takes it up. The turn then ends with a response
/// of what it had produced
/// ([`was_cancelled`](ChatResponse::was_cancelled)), not with an error.
///
/// The harness has one halt for the whole session, so stopping a turn also
/// stops everything else under way there: the timers and background commands
/// the agent has set, daemons included, and any other turn it has the
/// message of and has not answered: one waiting on its subagents, or one
/// just sent. That turn's tools are aborted, and its response says it was
/// cancelled too. Its message is not sent again.
///
/// An async tool stops at its next `.await`. A tool whose body blocks its
/// thread, and a hook, cannot be stopped: each is abandoned, runs to its
/// end, and its result is discarded.
#[derive(Clone)]
pub struct CancelHandle {
    turn: TurnId,
    commands: UnboundedSender<Command>,
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelHandle")
            .field("turn", &self.turn)
            .finish_non_exhaustive()
    }
}

impl CancelHandle {
    /// Cancels the turn. Returns at once; the turn ends when the harness
    /// has stopped, or after five seconds if it does not.
    pub fn cancel(&self) {
        // The agent is gone, and its turns with it.
        let _ = self.commands.send(Command::Cancel(self.turn));
    }
}

/// The turns the agent starts itself, as [`AgentTurn`]s: a trigger's, a
/// timer's, a background command's. Obtain it with
/// [`background_turns`](super::AntigravityAgent::background_turns).
///
/// The stream ends when the session does, or when another call to
/// `background_turns` takes over. Dropping it lets the turns it has not
/// yielded run on unread.
#[must_use = "a stream of turns does nothing unless it is read"]
pub struct BackgroundTurns {
    turns: UnboundedReceiver<AgentTurn>,
}

impl std::fmt::Debug for BackgroundTurns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundTurns").finish_non_exhaustive()
    }
}

impl BackgroundTurns {
    pub(super) const fn new(turns: UnboundedReceiver<AgentTurn>) -> Self {
        Self { turns }
    }
}

impl Stream for BackgroundTurns {
    type Item = AgentTurn;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.turns.poll_recv(cx)
    }
}

impl Drop for BackgroundTurns {
    fn drop(&mut self) {
        self.turns.close();
        while let Ok(turn) = self.turns.try_recv() {
            turn.detach();
        }
    }
}

#[cfg(test)]
#[path = "agent_turn_tests.rs"]
mod tests;
