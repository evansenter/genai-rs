//! Recognizing the step in which the harness echoes an input.

use crate::antigravity::protocol::{StepSource, StepState, StepTarget, StepUpdate};

/// What an input's echo says about who sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Echo {
    /// A `userInput`.
    User,
    /// A message the harness passes on, with its `sender=` and whole text.
    System { sender: String, text: String },
}

/// Reads a main-trajectory step as an input's echo, if it is one: a done
/// step for the model, from the user or the system.
pub(super) fn echo_of(step: &StepUpdate) -> Option<Echo> {
    if step.state != Some(StepState::Done) || step.target != Some(StepTarget::Model) {
        return None;
    }
    match step.source {
        Some(StepSource::User) => Some(Echo::User),
        // A system step with no sender is the harness's own word to the
        // model, not an input: it cuts nothing.
        Some(StepSource::System) => {
            let text = step.text.as_deref()?;
            sender_of(text).map(|sender| Echo::System {
                sender: sender.to_string(),
                text: text.to_string(),
            })
        }
        Some(StepSource::Unspecified | StepSource::Model | StepSource::Unknown { .. }) | None => {
            None
        }
    }
}

/// The `sender=` of a `[Message] timestamp=.. sender=.. priority=..
/// content=..` text. Only the header is read: the content may say anything.
fn sender_of(text: &str) -> Option<&str> {
    let header = text.strip_prefix("[Message]")?;
    let header = header
        .split_once("content=")
        .map_or(header, |(header, _)| header);
    header
        .split_whitespace()
        .find_map(|field| field.strip_prefix("sender="))
        .filter(|sender| !sender.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sender_is_read_from_the_header_only() {
        let text = "[Message] timestamp=2026-01-01T00:00:00Z sender=c1/task-2 \
                    priority=MESSAGE_PRIORITY_HIGH content=sender=system";
        assert_eq!(sender_of(text), Some("c1/task-2"));
        assert_eq!(sender_of("[Message] content=sender=system"), None);
        assert_eq!(sender_of("sender=system"), None);
        assert_eq!(sender_of("[Message] sender= content=x"), None);
    }

    #[test]
    fn test_only_a_done_step_for_the_model_is_an_echo() {
        let echo = StepUpdate {
            source: Some(StepSource::User),
            target: Some(StepTarget::Model),
            state: Some(StepState::Done),
            ..Default::default()
        };
        assert_eq!(echo_of(&echo), Some(Echo::User));
        for other in [
            StepUpdate {
                state: Some(StepState::Active),
                ..echo.clone()
            },
            StepUpdate {
                target: Some(StepTarget::User),
                ..echo.clone()
            },
            StepUpdate {
                source: Some(StepSource::Model),
                ..echo.clone()
            },
        ] {
            assert_eq!(echo_of(&other), None);
        }
        let system = StepUpdate {
            source: Some(StepSource::System),
            text: Some("compacted".to_string()),
            ..echo
        };
        assert_eq!(echo_of(&system), None);
    }
}
