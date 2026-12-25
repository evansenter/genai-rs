# Cancellable Turn Example

Stopping an agent mid-thought with `cancel_handle()`, and keeping what it
had already produced.

## Overview

`start_turn` returns the turn, and the turn's `cancel_handle()` is a cheap,
cloneable handle that stops it from anywhere — hand copies to a UI button,
a signal handler, and a watchdog at once.

This example asks for a long essay and halts once 200 characters of
*answer text* have streamed, then shows the partial answer that survived.
It fails if the turn runs on more than 30 seconds after the halt, keeps no
answer text, or never streams enough to halt on before its 180-second
budget, listing on stderr what the turn streamed (events by kind,
thinking, tool actions and the harness's error steps).

## The part worth reading twice

**A cancelled turn does not fail.** It resolves normally, carrying whatever
text it had produced, and `ChatResponse::was_cancelled` tells it from a
finished one.

(`AntigravityError::Turn` of kind `TurnFailure::Cancelled` is still the
outcome when the *harness* cancels a turn of its own accord. Different
event.)

## What it covers that the other examples don't

| Surface | Why it matters |
|---------|----------------|
| `cancel_handle()` from another task | Stops a turn that something else is reading |
| Cancelling on a condition | A timer races the model; real output does not |
| Partial output | The text produced before the halt is in the response |
| Contrast with `with_turn_timeout` | The timeout *errors* and discards the turn; cancel succeeds and keeps it |

## Running

```bash
pip install google-antigravity==0.1.24   # or set ANTIGRAVITY_HARNESS_PATH
export GEMINI_API_KEY=...
cargo run --example cancellable_turn --features antigravity

# Watch the halt and the terminal state it produces:
LOUD_WIRE=haltRequest,trajectoryStateUpdate cargo run --example cancellable_turn --features antigravity
```

## Gotchas

- **Thinking deltas are not answer text.** Halting mid-thought keeps
  nothing. Trigger on `TextDelta` if partial output is the point — an
  earlier draft of this example halted after 404 characters of *thinking*
  and kept an empty string.
- **Ask for the answer in the reply.** On harness 0.1.23 an agent with no
  tools enabled can still answer a request for long writing with a tool
  call. Nothing streams while the model writes it, the call fails as
  malformed minutes later, and the harness retries the model call, so a
  halt keyed on answer text waits the whole time. The prompt asks for the
  essay as the reply, in plain text with no tools or files, and sets no
  pace; `docs/ANTIGRAVITY_BRIDGE_DESIGN.md` records how that wording was
  measured.
- **A cancel belongs to its turn.** Before the message is sent it drops the
  message, and once the turn is over it does nothing.
- **Dropping the turn cancels it too**; `detach()` lets it run on unread.
- **The harness has one halt for the session**, so a cancel also stops the
  timers and background commands the agent has set.
- The harness's `context canceled` stderr line is the expected trace of a
  successful halt, not an error to alert on.
