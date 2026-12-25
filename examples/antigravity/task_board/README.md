# Task Board Example

A team of agents that plans, shares and checks its own work, on a board that
Rust code keeps honest.

## Overview

Customers could not check out. A **lead** plans the investigation as tasks on
a shared board, **workers** claim them and read the logs, and **reviewers**
check each finding against the files. Only accepted findings reach the lead,
which cannot read the logs itself. It is woken by each one, and either files
more tasks or reports the cause.

```text
 lead --files tasks--> +-------+ --claims--> worker  (up to 3 at once)
  ^                    | board |              | finding + quoted lines
  |                    +-------+ <------------+
  |                     |     ^
  +--accepted findings--+     +--accept / send back-- reviewer (up to 2)
```

The logs mislead: the service that logs the errors, which was also the last
one deployed, is not the cause. No single file gives the whole answer.

## What it covers that the other examples don't

| Surface | Where | Why it matters |
|---------|-------|----------------|
| Several `AntigravityAgent`s in one program | `crew.rs` | Each is a process with its own context, gates and budget |
| A `ToolService` per agent | `tools.rs` | The tool knows who is calling. A name passed as an argument is whatever the model writes |
| `add_custom_trigger` + `background_turns` | `roles.rs`, `crew.rs` | The lead reacts to the board without being polled |
| `AgentEvent`s as a heartbeat | `crew.rs` | Leases expire on their own when an agent dies |
| `on_stop` as a duty | `roles.rs` | Nobody leaves with a task in hand |
| `total_usage()` against a ceiling | `crew.rs` | What the whole team spent, while it is spending it |

`board.rs` is the state machine and its event log, `view.rs` prints it, and
`checks.rs` holds the answer key and replays the log. None of the three starts
or talks to an agent.

## How it proves its claim

The run exits with an error unless

1. a separate checker finds every logged event legal,
2. every task was accepted by an agent other than its author,
3. at least two workers were at work at the same time,
4. a worker was dropped mid-task,
5. the dropped worker's lease ran out and another worker finished its task,
6. the lead was woken by the board, and
7. its report names the right service, deploy and first failure.

**The dropped worker is an injected fault**, once per run, printed as
`INJECTED FAULT`. The supervisor drops the agent, which kills its process, and
tells the board nothing.

A worker or reviewer that fails for a reason of its own, by not starting,
during its turn or by exiting badly, is reported and replaced, and what it held
goes back to the board at once. A task's three attempts and the run's 24
sessions bound that. The lead is not replaced: if its session fails before it
has reported, so does the run. A report it has filed stands.

## Running

```bash
pip install google-antigravity==0.1.24   # or set ANTIGRAVITY_HARNESS_PATH
export GEMINI_API_KEY=...
cargo run --example task_board --features antigravity
```

It takes two to three minutes and about 0.7M tokens. It stops as a failure at 8
minutes, 3M tokens or 24 sessions, and on Ctrl-C or a SIGTERM. None of these
leaves a process or a temporary file behind.

The whole team also runs without a key, on scripted models:
`tests/antigravity_scripted/task_board.rs`. CI runs that on every pull
request, and this example, live, once a week and on demand.

## Gotchas

- **A model that is thinking gives no sign of life.** No event arrives between
  the start of a model call and its first text or tool call, so a lease has to
  outlast the longest call. Here workers think at `ThinkingLevel::Low` and
  write short findings. With neither, a call can outlast the 45 seconds, and a
  healthy worker loses its task.
- **Every write to the board shows a token** that only the current lease has.
  A worker that comes back late is refused, not merged.
- **Check quotes by program.** `submit_finding` looks each one up and refuses
  what is not there, which leaves the reviewer to judge the reasoning.
- **A trigger's message is written before it is delivered.** If the lead is
  busy it waits its turn, so it says what happened, not how things stand.
- **The harness lets file tools read the system's temporary directory** as
  well as the workspace. The pre-tool hook here allows only the workspace.
