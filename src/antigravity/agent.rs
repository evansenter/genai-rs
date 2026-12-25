//! The agent's handle: starting turns, subscribing to the agent's own, and
//! shutting down. The task that does the work is in `driver/`.

use super::agent_turn::{AgentTurn, BackgroundTurns};
use super::driver::ending::Life;
use super::driver::{Command, Connection, Driver, Shared};
use super::process::HarnessProcess;
use super::prompt::{Prompt, user_input};
use super::protocol::{self, StepUpdate};
use super::usage::UsageLedger;
use super::{AgentBuilder, AntigravityError, ChatResponse, TurnOrigin, triggers};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

mod opening;

pub(super) use opening::Opening;

/// A running Antigravity agent session.
///
/// Created with [`AntigravityAgent::builder`]. [`chat`](Self::chat) sends a
/// message and waits for the answer; [`start_turn`](Self::start_turn)
/// returns the turn as an [`AgentTurn`], to stream, cancel or leave running.
/// The agent also starts turns of its own, on a trigger, a timer or a
/// background command that ended:
/// [`background_turns`](Self::background_turns) yields those.
///
/// A task of the agent's own reads the harness and runs the tools, hooks and
/// policies, whether or not anything waits on a turn. So the methods take
/// `&self`, and one agent can be shared between tasks in an [`Arc`].
/// Messages are sent to the agent one at a time, in order, and answered in
/// that order but for one case: while a turn waits on its subagents the next
/// message goes through, and may be answered first.
///
/// Call [`shutdown`](Self::shutdown) for a graceful exit (the harness then
/// persists trajectories); dropping the agent kills the harness process
/// without persistence.
pub struct AntigravityAgent {
    /// Aborts the driver when the agent is dropped.
    _driver: AbortOnDrop,
    /// Taken by the shutdown that ends it. Dropping it kills the process.
    harness: tokio::sync::Mutex<Option<HarnessProcess>>,
    harness_version: Option<String>,
    commands: UnboundedSender<Command>,
    /// The next turn's id, shared with the driver, which names the turns
    /// the agent starts itself.
    ids: Arc<AtomicU64>,
    life: Arc<Life>,
    turn_timeout: Option<Duration>,
    conversation_id: Option<String>,
    initial_history: Vec<StepUpdate>,
    /// The OS command sandbox status the harness reported at init.
    sandbox_status: Option<protocol::SandboxStatus>,
    usage: UsageLedger,
    /// The triggers' tasks; aborted on shutdown and on drop.
    trigger_tasks: Mutex<triggers::TriggerTasks>,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl std::fmt::Debug for AntigravityAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AntigravityAgent")
            .field("harness_version", &self.harness_version)
            .field("conversation_id", &self.conversation_id)
            .field("alive", &self.is_alive())
            .finish_non_exhaustive()
    }
}

impl AntigravityAgent {
    /// Starts building an agent.
    #[must_use]
    pub fn builder() -> AgentBuilder {
        AgentBuilder::default()
    }

    /// Hands an opened conversation to a driver and starts the triggers.
    pub(super) fn run(
        opening: Opening,
        turn_timeout: Option<Duration>,
        interval_triggers: Vec<triggers::TriggerConfig>,
        custom_triggers: Vec<triggers::CustomTrigger>,
    ) -> Self {
        let harness_version = opening.harness.version().map(str::to_owned);
        let (commands, receiver) = unbounded_channel();
        let ids = Arc::new(AtomicU64::new(1));
        let life = Arc::new(Life::default());
        let (idle, watch_idle) = watch::channel(true);
        let driver = Driver::new(
            Connection {
                session: opening.session,
                client: opening.client,
                conversation_id: opening.conversation_id.clone(),
                stderr: opening.harness.stderr_ring(),
                harness_version: harness_version.clone(),
                turn_timeout,
            },
            receiver,
            Shared {
                commands: commands.clone(),
                ids: Arc::clone(&ids),
                life: Arc::clone(&life),
                idle,
                usage: opening.usage.clone(),
            },
        );
        let context = triggers::TriggerContext::new(watch_idle, trigger_delivery(&commands, &life));
        let mut trigger_tasks = triggers::TriggerTasks::default();
        for trigger in interval_triggers {
            trigger_tasks.push(triggers::spawn_trigger_task(trigger, context.clone()));
        }
        for trigger in custom_triggers {
            trigger_tasks.push(triggers::spawn_custom_trigger(trigger, context.clone()));
        }
        Self {
            _driver: AbortOnDrop(tokio::spawn(driver.run())),
            harness: tokio::sync::Mutex::new(Some(opening.harness)),
            harness_version,
            commands,
            ids,
            life,
            turn_timeout,
            conversation_id: opening.conversation_id,
            initial_history: opening.initial_history,
            sandbox_status: opening.sandbox_status,
            usage: opening.usage,
            trigger_tasks: Mutex::new(trigger_tasks),
        }
    }

    /// The conversation id assigned by the harness. Persist it together
    /// with [`AgentBuilder::with_save_dir`] to resume the session later.
    /// It is also the id of the agent's own trajectory (see
    /// [`TrajectoryRef`](super::TrajectoryRef)).
    #[must_use]
    pub fn conversation_id(&self) -> Option<&str> {
        self.conversation_id.as_deref()
    }

    /// Steps restored from a saved conversation, when resuming.
    #[must_use]
    pub fn initial_history(&self) -> &[StepUpdate] {
        &self.initial_history
    }

    /// Whether the harness can run `run_command` inside the OS sandbox, as
    /// it reported at start-up. With
    /// [`RunCommandOptions::with_sandbox`](super::RunCommandOptions::with_sandbox)
    /// on and `available` false, commands fail rather than run unsandboxed
    /// (`spawn()` also logs a `warn!`). `None` when the harness reported
    /// nothing.
    #[must_use]
    pub fn sandbox_status(&self) -> Option<&protocol::SandboxStatus> {
        self.sandbox_status.as_ref()
    }

    /// The tokens the session has used so far, subagents' and the agent's
    /// own turns' included. A resumed session goes on from its saved total.
    /// `None` until the harness reports any.
    ///
    /// Can be read at any time: during a turn, after one that failed, and
    /// once the session is over. For one turn's tokens see
    /// [`ChatResponse::usage`].
    #[must_use]
    pub fn total_usage(&self) -> Option<protocol::UsageMetadata> {
        self.usage.total()
    }

    /// [`total_usage`](Self::total_usage) by trajectory: the agent's own,
    /// under its [`conversation_id`](Self::conversation_id), and each
    /// subagent's, under the id its events carry
    /// ([`TrajectoryRef::id`](super::TrajectoryRef::id)).
    #[must_use]
    pub fn usage_by_trajectory(&self) -> BTreeMap<String, protocol::UsageMetadata> {
        self.usage.by_trajectory()
    }

    /// The `google-antigravity` version of the running harness, read from
    /// the wheel install the binary sits in. `None` when the binary is not
    /// inside one (a hand-placed copy).
    ///
    /// `spawn()` only warns (but for subagents beside a gate, which it refuses
    /// on a harness before 0.1.24) when this differs from
    /// [`SUPPORTED_HARNESS_VERSION`](super::SUPPORTED_HARNESS_VERSION). To
    /// refuse a mismatch, compare the two and shut the agent down:
    ///
    /// ```rust,no_run
    /// use genai_rs::antigravity::SUPPORTED_HARNESS_VERSION;
    ///
    /// # async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
    /// if agent.harness_version() != Some(SUPPORTED_HARNESS_VERSION) {
    ///     agent.shutdown().await?;
    ///     return Err("unsupported localharness version".into());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn harness_version(&self) -> Option<&str> {
        self.harness_version.as_deref()
    }

    /// Whether the session can still run a turn. False once it is over: the
    /// agent was shut down, a turn's failure ended the session
    /// ([`TurnFailure::ends_session`](super::TurnFailure::ends_session)), or
    /// the harness went away or stopped reading. Every later turn then fails with
    /// [`AntigravityError::ConnectionClosed`]; spawn a new agent.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.life.is_alive()
    }

    /// Sends a message and waits for the agent's answer.
    ///
    /// The message is a string, or a [`Prompt`] of text, [`Media`] and
    /// [`SlashCommand`](super::SlashCommand)s. It waits its turn behind the
    /// messages sent before it, and behind a turn the agent started itself,
    /// but not behind a turn that waits on its subagents: it may be answered
    /// before that one, and cancelling it then ends that one too. Rarely,
    /// harness 0.1.24 drops a message that arrives just as such a subagent
    /// reports back. The turn then fails with
    /// [`TurnFailure::Trajectory`](super::TurnFailure::Trajectory), and the
    /// session is over.
    ///
    /// `chat` resolves once the agent has answered. Timers and background
    /// commands the agent has set may still be pending
    /// ([`ChatResponse::has_pending_tasks`]); what they lead to is a turn of
    /// its own (see [`background_turns`](Self::background_turns)). Subagents
    /// are waited for: their work is part of the answer.
    ///
    /// # Cancellation
    ///
    /// Dropping the future before it resolves (an outer
    /// `tokio::time::timeout`, a losing `select!` branch) cancels the turn,
    /// as [`CancelHandle`](super::CancelHandle) describes. To let a turn
    /// outlive its caller, use [`start_turn`](Self::start_turn) and
    /// [`AgentTurn::detach`].
    ///
    /// # Errors
    ///
    /// [`AntigravityError::Config`] for an empty [`Prompt`];
    /// [`AntigravityError::Turn`] when the turn fails, its `kind` saying
    /// why (a model backend error, an error of the harness's own, a
    /// cancellation by the harness, or a pre-turn denial);
    /// [`AntigravityError::Timeout`] past the
    /// [turn timeout](AgentBuilder::with_turn_timeout), which starts with
    /// the call (a harness that stopped reading fails here too, its
    /// `operation` naming the message it did not take; with no turn timeout,
    /// a send it has not taken after 30 seconds fails, and ends the session);
    /// [`AntigravityError::ConnectionClosed`] or
    /// [`AntigravityError::WebSocket`] when the connection to the harness
    /// fails, and `ConnectionClosed`, without sending the message, once the
    /// session is over (see [`is_alive`](Self::is_alive)); and
    /// [`AntigravityError::Protocol`] when the harness sends a message this
    /// client cannot parse.
    ///
    /// [`Media`]: super::Media
    pub async fn chat(&self, prompt: impl Into<Prompt>) -> Result<ChatResponse, AntigravityError> {
        self.start_turn(prompt).response().await
    }

    /// Sends a message and returns its turn at once, to stream, cancel or
    /// leave running. The message is a string or a [`Prompt`], and waits its
    /// turn, as for [`chat`](Self::chat).
    ///
    /// Whatever goes wrong, an empty prompt included, the turn reports, as
    /// listed for `chat`. The [turn timeout](AgentBuilder::with_turn_timeout)
    /// starts with this call, not with the first read.
    pub fn start_turn(&self, prompt: impl Into<Prompt>) -> AgentTurn {
        let id = self.ids.fetch_add(1, Ordering::Relaxed);
        let (reader, messages) = unbounded_channel();
        let turn = AgentTurn::new(id, TurnOrigin::User, self.commands.clone(), messages);
        let input = match user_input(prompt) {
            Ok(input) => Box::new(input),
            Err(error) => return turn.refused(error),
        };
        let deadline = self
            .turn_timeout
            .and_then(|timeout| tokio::time::Instant::now().checked_add(timeout));
        let start = Command::Start {
            id,
            input,
            deadline,
            reader,
        };
        if self.commands.send(start).is_err() {
            return turn.refused(self.life.gone());
        }
        turn
    }

    /// The turns the agent starts itself, from now on: when a
    /// [trigger](AgentBuilder::add_trigger) sends it a message, a timer it
    /// set fires, or a background command it started ends.
    ///
    /// Those turns run whether or not anyone subscribes, with their tools,
    /// hooks and policies; without a subscriber, what they report is
    /// discarded, and a turn that began before the call is not yielded.
    /// Every later one is, however long the stream is left unread.
    ///
    /// There is one subscriber at a time: another call takes over, and the
    /// earlier stream ends.
    ///
    /// Each item is an [`AgentTurn`], so dropping one before its end cancels
    /// it.
    ///
    /// ```rust,no_run
    /// use futures_util::StreamExt;
    ///
    /// # async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut turns = agent.background_turns();
    /// while let Some(turn) = turns.next().await {
    ///     let origin = turn.origin().clone();
    ///     println!("{origin:?}: {}", turn.response().await?.text());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn background_turns(&self) -> BackgroundTurns {
        let (subscriber, turns) = unbounded_channel();
        let _ = self.commands.send(Command::Subscribe(subscriber));
        BackgroundTurns::new(turns)
    }

    /// Gracefully shuts down: closes the WebSocket (the harness serializes
    /// its trajectory), closes stdin (EOF triggers the harness's clean
    /// exit), then escalates to SIGTERM and SIGKILL if it lingers.
    ///
    /// Turns still pending fail with [`AntigravityError::ConnectionClosed`],
    /// but one that waits only for its
    /// [post-turn hook](AgentBuilder::on_post_turn) returns its response.
    /// A second call waits for the first, if it is still at it, and returns
    /// `Ok`.
    ///
    /// # Errors
    ///
    /// [`AntigravityError::HarnessExited`] when the harness exits with a
    /// failure status, which usually means it did not save the trajectory.
    pub async fn shutdown(&self) -> Result<(), AntigravityError> {
        let mut harness = self.harness.lock().await;
        if harness.is_none() {
            return Ok(());
        }
        // Summarize protocol drift once, at the natural end of a session.
        // Individual `warn!`s scroll past mid-run; the aggregate is what
        // tells you the harness spoke a dialect this build only partly
        // understands — the failure mode that otherwise presents as
        // "it just didn't do anything".
        let drift = protocol::drift_report();
        if !drift.is_empty() {
            tracing::warn!(
                "This process has seen {} unrecognized antigravity wire value(s) — this \
                 build may not fully understand this harness (see \
                 SUPPORTED_HARNESS_VERSION). Cumulative across agents in this process: {:?}",
                drift.values().sum::<usize>(),
                drift
            );
        }
        self.trigger_tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .abort_all();
        let (done, stopped) = oneshot::channel();
        // Either fails only when the driver has stopped already.
        if self.commands.send(Command::Shutdown(done)).is_ok() {
            let _ = stopped.await;
        }
        self.life.end();
        match harness.take() {
            Some(harness) => harness.shutdown().await,
            None => Ok(()),
        }
    }
}

/// Sends a trigger's message through the driver.
fn trigger_delivery(commands: &UnboundedSender<Command>, life: &Arc<Life>) -> triggers::Deliver {
    let (commands, life) = (commands.clone(), Arc::clone(life));
    Arc::new(move |message| {
        let (commands, life) = (commands.clone(), Arc::clone(&life));
        Box::pin(async move {
            let (written, sent) = oneshot::channel();
            commands
                .send(Command::Trigger { message, written })
                .map_err(|_| life.gone())?;
            sent.await.unwrap_or_else(|_| Err(life.gone()))
        })
    })
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
