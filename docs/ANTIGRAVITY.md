# Antigravity Harness Guide

`genai_rs::antigravity` is a native Rust client for the `localharness` agent
runtime that ships with Google's [`google-antigravity`](https://pypi.org/project/google-antigravity/)
Python SDK. The harness binary *is* the agent: model calls, streaming,
history/compaction, built-in tools (shell, file edits, grep, web search,
image generation), MCP, subagents, and trajectory persistence all run inside
it. This module speaks its protocol directly — no Python in the loop — so
your tools, hooks, and policies are ordinary Rust.

> **Note**: The code blocks in this guide compile as doctests under the
> `antigravity` feature (`cargo test --doc --all-features`); hidden setup
> lines supply the `agent` and builder they use. They are `no_run`, since
> running one needs the harness binary and a key. `examples/antigravity/`
> and `tests/antigravity_harness.rs` run the same APIs against a real
> harness.

## Setup

Enable the feature:

```toml
[dependencies]
genai-rs = { version = "0.17", features = ["antigravity"] }
```

Install the harness binary (it ships inside the platform-specific wheel):

```bash
pip install google-antigravity==0.1.24
```

### Version pinning

The harness wire protocol is internal to Google's SDK and changes across
0.1.x releases. Each genai-rs release is verified against exactly one wheel
version, exposed as `antigravity::SUPPORTED_HARNESS_VERSION` (currently
`0.1.24`) — pin that version. 0.1.23 takes everything this build sends but
**does not hold a subagent's tool calls to your policies, hooks and
workspace containment**, so there `spawn()` refuses an agent that has both
subagents and one of those (see [Subagents](#subagents)). 0.1.18 rejects the `runWorkflow` toggle this
build writes at init (`unknown field "runWorkflow"`, surfaced as
`InitFailed`), and older harnesses fail as in the second worked example
below.

**Unknown-value preservation is not the same as forward compatibility.**
Unrecognized events, fields, and enum values are preserved in `Unknown`
variants and `extra` maps rather than erroring (the crate's Evergreen
philosophy), so a newer harness will not crash the bridge. But when a
*renamed* value is one the bridge **matches on**, preservation is exactly
what makes the breakage silent: the match simply stops firing.

The 0.1.5 → 0.1.10 upgrade is the worked example. `STATE_IDLE` became
`STATE_FULLY_IDLE`, and since only that value ends a turn, every turn ran
to its timeout with no error, no failed parse, and a single `warn!` as the
only evidence. `usageMetadata` likewise became `usageUpdate`, silently
zeroing token accounting. Both old spellings are now accepted as aliases,
so the bridge still *reads* either spelling — but the lesson generalizes:
when moving to an unverified harness, run the integration suite
(`--run-ignored all -E 'binary(antigravity_harness)'`) rather than
trusting that a clean parse means a working bridge, and see
[Debugging](#debugging) for the drift diagnostics that surface this class
of mismatch.

The 0.1.10 → 0.1.18 upgrade broke the other direction. The harness dropped
the plain-string `userInput` arm and renamed the multi-part
`complexUserInput` arm to `userInput`, so a user message is now always
`{"userInput": {"parts": [{"text": ...}]}}`. The old
`{"userInput": "hello"}` is a harness-side *parse error* — reported on its
stderr (`failed to unmarshal InputEvent`) and nowhere else — so every turn
failed to start and ran to its timeout. An outbound shape cannot be
aliased: the harness accepts exactly one, which is why a build drives a
single revision (0.1.24 today). The drift guard now checks field *types* as well as names,
since `userInput` kept its name while changing shape.

**The version is checked at spawn.** The binary carries no version of its
own, so `spawn()` reads it from the wheel install the binary sits in
(`google_antigravity-<version>.dist-info` beside
`google/antigravity/bin/localharness`, or `localharness.exe` on Windows,
following a `PATH` symlink into its venv) and logs a `warn!` when it differs from `SUPPORTED_HARNESS_VERSION`.
`AntigravityAgent::harness_version()` returns it (`None` for a binary that
is not inside a wheel install). A known mismatch is also named in an
`InitFailed` message and in a turn's `Timeout` diagnosis.

It warns rather than refuses (D-019) because the failures a mismatch
causes are already loud (an init rejection with the harness's reason, or a
timeout that now names the version), and because running a newer wheel on
purpose is how a harness bump is tested. To refuse one, compare the two
yourself:

```rust,no_run
use genai_rs::antigravity::SUPPORTED_HARNESS_VERSION;

# async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
if agent.harness_version() != Some(SUPPORTED_HARNESS_VERSION) {
    agent.shutdown().await?;
    return Err("unsupported localharness version".into());
}
# Ok(())
# }
```

New releases are watched for you: the `antigravity-release-watch.yml`
workflow compares PyPI's latest `google-antigravity` with the pin daily
and, when they differ, opens an `antigravity-release` issue with a diff of
the two wheels' protobuf descriptors and of the Python SDK options they
expose (the keys of the parity table in `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`).

### Binary discovery

`spawn()` finds the binary in this order:

1. `AgentBuilder::with_harness_path(...)` — explicit path.
2. `ANTIGRAVITY_HARNESS_PATH` environment variable (the same variable the
   Python SDK honors).
3. `google/antigravity/bin/localharness` inside `python3`'s site-packages,
   then, on Windows, inside `python`'s, then inside those of the `py`
   launcher's Python 3 (`py -3`).
4. `localharness` on `PATH`.

On Windows steps 3 and 4 look for `localharness.exe` first, the name the
Windows wheel ships, as the Python SDK does. Step 3 asks `python` there
because python.org's Windows installer provides no `python3`, and `py -3`
because the launcher it installs can be on `PATH` when `python` is not;
each is started only when the interpreters before it lack the harness.

A path given in step 1 or 2 is the harness, as the Python SDK takes the
variable's: when it is not a file, `spawn()` fails with
`AntigravityError::HarnessNotFound` naming it, and nothing else is searched,
so a mistyped path cannot start a different harness. An empty
`ANTIGRAVITY_HARNESS_PATH` counts as unset. Any other miss returns
`HarnessNotFound` listing every location searched. The search runs on
tokio's blocking pool, not on your runtime's threads, and each interpreter
gets 10 seconds to list its site-packages before the search moves on (on
Windows from `python3` to `python` to `py -3`, then to `PATH`). The read
of the installed wheel's version beside the binary gets the same 10
seconds, on a thread of its own, so a read abandoned at the limit does not
hold up your runtime's shutdown. File checks and the start
of the binary itself are not bounded.

## Quick start

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, policy};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let agent = AntigravityAgent::builder()
    .with_api_key(std::env::var("GEMINI_API_KEY")?)
    .with_model(genai_rs::DEFAULT_MODEL)
    .with_system_instructions("You are a code-review assistant.")
    .add_workspace("/path/to/repo")
    .add_policy(policy::deny_all())
    .add_policy(policy::allow("view_file"))
    .spawn()
    .await?;

let response = agent.chat("Summarize the layout of this repo.").await?;
println!("{}", response.text());

agent.shutdown().await?;   // graceful: the harness persists its trajectory
# Ok(())
# }
```

`spawn()` launches the harness, performs the stdio handshake, connects to
its localhost WebSocket, and initializes the conversation. The connect
makes up to five attempts with backoff between them, each given 5
seconds, so a harness that accepts the connection but never answers
fails `spawn()` with `InitFailed` after about 26.5 seconds. `shutdown()`
closes the WebSocket and stdin (the harness's graceful-exit signal; the
harness then stops the commands it started itself), and escalates to
SIGTERM/SIGKILL only if it lingers. Dropping the agent without `shutdown()`
kills the harness immediately — no zombie, but no trajectory persistence
either.

On Linux and macOS every kill reaches the processes the harness started,
not just the harness: it runs in its own process group, and the forced
paths (drop, an init failure, the shutdown escalation) signal that group
*and* the process group of each of its children. The second part matters
because the harness gives every `run_command` command a process group of
its own (0.1.23), so a kill of the harness or its group alone left those
commands running. A command that detaches itself (`setsid`, a
double-forked daemon) is still out of reach. Other Unixes get the first
part only: the harness's children are listed through `/proc` on Linux and
libproc on macOS, so elsewhere the kill reaches the harness's group, and
the `run_command` commands keep running. On every Unix the harness is in
its own group, so a terminal's Ctrl-C reaches only your process; when it
exits, the harness sees stdin close and shuts down gracefully.

On Windows the forced paths end the harness process only: there are no
process groups to signal, so the `run_command` commands it started keep
running after a dropped agent, a failed `spawn()` or an escalated
shutdown. Only the graceful exit stops them there, so call `shutdown()`
and let it finish. Stdio MCP servers are not affected on Linux and macOS:
they exit at the end of their stdin, which closes when the harness dies.
That is unverified on Windows (#536).

### Images, documents and slash commands

`chat` and `start_turn` take a string or a `Prompt`, which holds text,
inline media and slash commands in order (the Python SDK's content
primitives):

```rust,no_run
use genai_rs::antigravity::{Media, Prompt, SlashCommand};

# async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
let prompt = Prompt::new()
    .add_slash_command(SlashCommand::Plan)
    .add_text("What does this chart show, and what should we change?")
    .add_media(Media::from_file("q3-revenue.png")?);
let response = agent.chat(prompt).await?;
# let _ = response;
# Ok(())
# }
```

`Media` is one type for images, documents, audio and video: the MIME type
says which (`Media::new(bytes, "application/pdf")`, or `Media::from_file`
from the extension). The harness hands it to the model as inline data after
the text. Harness 0.1.23 drops a media item's `with_description` before the
model sees it, so say what matters in a text part. `SlashCommand::Plan`
reaches the model as `/plan` before the text, the harness's cue to plan
before acting.

## System instructions

The harness writes a system prompt of its own (7 to 10 thousand characters
on 0.1.23): tool guidance, safety rules, the workspace list, the skills
list and the built-in subagents. `with_system_instructions` **adds to** it,
as the Python SDK does: a string becomes a `<user_system_instructions>`
section at the end. `SystemInstructions` covers the other two forms:

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, SystemInstructions};

// Added to the harness's prompt (the default for a string).
let appended = AntigravityAgent::builder()
    .with_system_instructions("Review for security issues only.");

// The harness's prompt with its identity line replaced and a section added.
let edited = AntigravityAgent::builder().with_system_instructions(
    SystemInstructions::harness_default()
        .with_identity("You are Tern, a release-notes writer.")
        .add_section("style", "Write in the past tense."),
);

// Replaced entirely: you write the whole prompt.
let custom = AntigravityAgent::builder()
    .with_system_instructions(SystemInstructions::custom("You only answer `ok`."));
# let _ = (appended, edited, custom);
```

Replacing the prompt drops the tool guidance and safety rules with it, and
skills from `add_skills_path` become invisible to the model, so prefer the
appended forms. Before 0.14 a string replaced the prompt; pass
`SystemInstructions::custom(text)` for that behavior (D-023).
`Subagent::with_system_instructions` takes the same type.

## Workspaces

`add_workspace(path)` (or `with_workspace(path)` to replace) points the
harness's built-in tools at a directory and, by default, **confines the file
tools to it**: a file read outside the workspaces fails with `Access to path
"…" is denied`. `run_command` is not path-contained (a shell command reads
whatever the process can), so keep it off or gate it when the boundary
matters. The harness still allows the system temp directory and its own
`~/.gemini/antigravity/brain`, so don't treat `$TMPDIR` as private from the
agent. The harness enforces containment only when the client sends a policy
config; before `with_workspace_containment` (on by default), this crate
didn't, and an agent could read any file the process could. Turn it off
only to reach outside the workspaces, behind a pre-tool hook or policy.
It confines a subagent's tool calls too (see [Subagents](#subagents)).

The harness's own prompt lists the workspaces ("Active Workspaces",
verified on 0.1.23 for agents and subagents). [Custom
instructions](#system-instructions) replace that prompt, so the model would
otherwise not know their paths. With custom instructions `genai-rs`
therefore **announces the workspace root(s) to the model**: it adds a
short, clearly delimited note listing the configured root(s) at send time
(your instructions are never mutated). Without this, agents guess paths
(`/workdir`, `/workspace`, …) and wander.

```rust,no_run
# use genai_rs::antigravity::{AntigravityAgent, SystemInstructions};
let builder = AntigravityAgent::builder()
    .add_workspace("/path/to/repo")
    .with_system_instructions(SystemInstructions::custom("Audit this repo."))
    // workspace announcement is ON by default for custom instructions;
    // turn it off to ground the model yourself:
    .with_workspace_announcement(false)
    // ...
    ;
# let _ = builder;
```

The same note goes to each subagent with custom instructions.
The wire protocol has no native workspace-announcement field
(`FilesystemWorkspace` carries only the `directory`; `enforce_workspace_validation`
governs *enforcement*, not disclosure), so this is prompt-level grounding.

## Built-in tools (capabilities)

The harness executes its own tool suite; you choose which tools the agent
sees. The default is the **read-only** set (`list_directory`,
`search_directory`, `find_file`, `view_file`, `finish`):

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, BuiltinTool, Capabilities};

// Read-only plus shell access:
let caps = Capabilities::read_only().enable(BuiltinTool::RunCommand);

// Everything but `schedule` (requires a policy — see below):
let caps = Capabilities::all();

// Custom tools only:
let caps = Capabilities::none();

let builder = AntigravityAgent::builder().with_capabilities(caps);
# let _ = builder;
```

That set deliberately differs from the Python SDK's `read_only()` in
0.1.23 (`view_file`, `read_url_content`, `schedule`, `finish`). The Python
SDK now calls the three local finders deprecated, but the harness still
serves them and a read-only agent without them can only open files by
guessing paths; `read_url_content` is network egress, so it is
write-capable here (like `search_web`); and `schedule` starts turns nobody
asked for, and no policy can refuse it:

- **`schedule`** (`BuiltinTool::Schedule`) lets the agent set timers and cron
  jobs. Each one that fires is a turn of the agent's own, which
  [`background_turns`](#background-turns) yields, with a `TurnOrigin::Task`.
  Until then `response.has_pending_tasks()` is true. A timer lasts as long
  as the session: `shutdown()` ends it, and so does any
  [cancel](#cancelling).

  **Enabling it is the only control.** The harness asks this client neither
  about a `schedule` call nor about the turn a timer starts, so no policy,
  `on_pre_tool` hook or `on_pre_turn` hook can limit how many timers the
  agent sets. `Capabilities::all()` therefore leaves it out: enable it by
  name. Beside a rule that would judge it (`deny_all()`, `policy::auto()`),
  `spawn()` fails until `policy::allow(BuiltinTool::Schedule)` says that it
  may run.
- **`manage_task`** (list/kill background tasks) is enabled exactly when
  `run_command` or `schedule` is. The harness does not ask about it either.

Every toggle is written explicitly, disabled ones included. Harness 0.1.18
treats an omitted toggle as off, but 0.1.10 had no toggle for `manage_task`
or `schedule` and exposed both to every agent — including the default
read-only one — so what "omitted" means is not something to rely on.

### Safety gate

Enabling any write-capable builtin (`run_command`, `edit_file`,
`create_file`, `generate_image`, `search_web`, `read_url_content`,
`invoke_subagent`, `ask_question`) or any MCP server **without a policy or
pre-tool hook** is an error at `spawn()` time — the same guard the Python SDK
enforces. Add `policy::allow_all()` for autonomous agents, or a
deny-by-default rule set. `schedule` alone does not ask for one, since it
would not obey it.

### Agent behavior

`with_agent_behavior(AgentBehavior::...)` (harness 0.1.18+) selects how the
harness frames the task in its system prompt: `Autonomous` (the harness
default when unset — verified byte-identical), `Interactive` (a human is
in the loop: clarifying questions, artifacts), or `Minimal` (a pruned
prompt for small-context models). `Subagent::with_agent_behavior` sets it
per subagent. The autonomous prompt tells the model *"the user will not
respond to questions"*, which is why [`ask_question`](#answering-agent-questions)
needs `Interactive`.

## Policies

Policies are declarative allow/deny/ask rules over tool names, with
optional conditions on the arguments. They are evaluated **in Rust**, in the
harness's pre-tool callback, which gates the agent's tool calls — builtin,
custom, MCP, `invoke_subagent` — and its subagents' before they run (D-022;
see [Subagents](#subagents)):

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, policy};

let builder = AntigravityAgent::builder()
    // deny everything, then allow specific tools:
    .add_policy(policy::deny_all())
    .add_policy(policy::allow("view_file"))
    .add_policy(policy::allow("get_weather"))       // a custom tool
    .add_policy(policy::confirm("run_command"))     // defer to on_pre_tool
    .on_pre_tool(|call| {
        // `None` (no readable command) must fail closed.
        match call.command_line() {
            Some(cmd) if !cmd.contains("rm ") => genai_rs::antigravity::PreToolDecision::Allow,
            _ => genai_rs::antigravity::PreToolDecision::deny("no deletions"),
        }
    })
    // ...
    ;
# let _ = builder;
```

Rules:

- **Precedence is the harness evaluator's** (verified on 0.1.23): a rule
  naming the tool beats a server-wide MCP rule (`mcp_<server>_*`), which
  beats the wildcard (`"*"`); within a tier, **deny beats ask beats
  allow**, whatever the registration order; then the first registered wins.
  So `[deny_all(), allow("x")]` allows only `x`, and `[allow("x"),
  deny("x")]` denies it.
- No matching rule = allow (default open, like the Python SDK), still
  subject to the `on_pre_tool` hook.
- `confirm(name)` defers to `on_pre_tool`; with no hook configured the call
  is **denied** (fail closed). `ask_user(name, handler)` asks the handler
  instead, handing it the call and the rule's reason. A handler that panics
  denies the call.
- `.when(condition)` applies a rule only to calls the condition accepts;
  others fall through to the next rule. A condition that panics denies.
  `.with_reason(text)` sets the message the model sees on a denial, and
  `.with_name(label)` the label in the default one.
- Targets: builtin wire names (`run_command`, `edit_file`,
  `invoke_subagent`, ...), custom tool names, MCP tools as
  `mcp_<server>_<tool>`, a server's tools as `mcp_<server>_*`, and every MCP
  tool as `mcp_*`. The harness names an MCP tool by its bare name beside a
  separate server field in its hook callbacks, and the bridge maps it onto
  these targets. The server-wide forms match that server field exactly
  (`ToolInvocation::server`), so `mcp_git_*` does not cover a server named
  `git_admin`. A full `mcp_<server>_<tool>` name can still be read two ways
  when one server's name plus `_` starts another's (`git`, `git_admin`);
  `spawn()` warns about such pairs. `start_subagent`, the subagent
  builtin's pre-0.1.18 name, still targets `invoke_subagent`. A
  `BuiltinTool` works as a target too: `policy::allow(BuiltinTool::ViewFile)`.
- **A target that names no tool the agent could have is an error at
  `spawn()`**, which suggests the closest names: a misspelled rule would
  never match. So is a `*` anywhere but in the forms above.
  `policy::deny("tool_of_a_newer_harness").unlisted()` lets a name through.
- **An MCP server's resources** are read with the harness's `list_resources`
  and `read_resource`, offered beside any server. Those names are targets,
  and `mcp_*` and `mcp_<server>_*` cover them too, by the server the call
  names: `allow("mcp_git_*")` also allows reading `git`'s resources. A call
  that names its server twice is denied.
- **Some of the harness's tools are never asked about**, so no policy
  (`deny_all()` included) and no pre-tool hook judges them. A rule that names
  one is an error at `spawn()`; what enables the tool is the only control:

  | Tools | Offered with |
  |-------|--------------|
  | `schedule`, `manage_task` | `BuiltinTool::Schedule` ([above](#built-in-tools-capabilities); an unconditional `allow` is taken) |
  | `manage_task` | `BuiltinTool::RunCommand` |
  | `manage_subagents`, `send_message` | `BuiltinTool::InvokeSubagent` |
  | `define_subagent` | `with_define_subagent_tool(true)` |
  | `list_skills`, `lookup_skill`, `lookup_skills` | skills |

  `call_mcp_tool` is not a target either: the harness asks about the MCP tool
  it calls, as `mcp_<server>_<tool>`.

```rust,no_run
# use genai_rs::antigravity::{AntigravityAgent, policy};
# let approved: Vec<serde_json::Value> = Vec::new();
# let _builder = AntigravityAgent::builder()
// Deny only the destructive commands; allow the rest.
.add_policy(policy::allow("run_command"))
.add_policy(
    policy::deny("run_command")
        // A command that cannot be read must be denied too.
        .when(|call| call.command_line().is_none_or(|cmd| cmd.contains("rm ")))
        .with_reason("Deleting files is not allowed here."),
)
// Ask a person about edits, from state the handler already has.
.add_policy(policy::ask_user("edit_file", move |call, _reason| approved.contains(&call.args)))
# ;
```

### The auto policy

`policy::auto()` turns on the harness's own model-judged safety assessment
(the Python SDK's `policy.auto()`): before a risky call (`run_command`,
`read_url_content`, …) runs, the harness has the model vet it, and a call
it flags is **denied** unless the policy's handler approves it. The handler
gets the harness's assessment as its reason:

```rust,no_run
# use genai_rs::antigravity::{AntigravityAgent, policy};
# let _builder = AntigravityAgent::builder()
.add_policy(policy::allow_all())
.add_policy(policy::auto().with_handler(|call, assessment| {
    eprintln!("{} flagged: {}", call.name, assessment.unwrap_or_default());
    false // refuse
}))
# ;
```

It runs harness-side, after this client's rules and hooks allowed the call,
and costs at least one model call per assessed tool call. At most one per
agent. Its `model` setting in the Python SDK is not offered: harness 0.1.23
ignores it.

### What a hook is handed

Since harness 0.1.18 the agent's tool calls — builtin,
custom, MCP, `invoke_subagent` — are gated by the harness's **pre-tool hook
callback**; no observed flow pauses for a tool confirmation any more. (A
subagent's calls are gated the same way since 0.1.24. The tools it
[never asks about](#policies) are the exception.) `ToolInvocation.args` on that path is
what the *model* passed, under the harness's own tool-schema names, which
are **not** the `ToolAction::args()` spellings (those are the step's action
record, `filePath`, `commandLine`, ...):

| Builtin | Argument names (0.1.18 and 0.1.23) |
|---------|-------------------------|
| `view_file` | `AbsolutePath`, `StartLine`, `EndLine`, `ContentOffset` |
| `list_directory` | `DirectoryPath` |
| `find_file` | `SearchDirectory`, `Pattern`, `Extensions`, `Excludes`, ... |
| `search_directory` | `SearchPath`, `Query`, `Includes`, `IsRegex`, ... |
| `run_command` | `CommandLine`, `Cwd`, `WaitMsBeforeAsync`, ... |
| `edit_file` | `TargetFile`, `TargetContent`, `ReplacementContent`, ... |
| `create_file` | `TargetFile`, `CodeContent`, `Overwrite`, `Append` (0.1.23), ... |
| `invoke_subagent` | `Subagents` (each with `TypeName`, `Prompt`, `Role`) |

**Read the two a gate usually needs with `ToolInvocation::command_line()` and
`path()`**, which know these names. Each is `None` when the call has no
readable value, or names it twice, and a gate should refuse on `None`.

Paths are plain absolute paths here, not `file://` URIs. For MCP tools the
bridge unwraps the harness's `{"Arguments": .., "ServerName": ..,
"ToolName": ..}` envelope, so the hook sees the tool's own arguments. The
names are harness-internal and version-specific (read them off a
`LOUD_WIRE=callHookRequest` trace), so **write gates that fail closed** on a
missing key: a check that indexes a key which is not there sees `Null` and,
written the obvious way, allows everything. The harness also ignores the
case of a name and takes the last of two that match, so `args["AbsolutePath"]`
can show a gate a different file from the one it opens.

The bridge fails closed on the case it can see: when the harness sends
arguments that are not valid JSON, a call that a pre-tool hook would judge
is **denied before the hook runs**, with a reason saying why (the hook
would otherwise have been handed `{}` and passed a path gate it should have
failed). Without a pre-tool hook, name-based policies decide as usual,
since they never read arguments. A custom tool call whose arguments decode
in neither of the harness's encodings is answered with an error instead of
running the tool on `Null`.

A pre-tool hook can also run the call on other arguments:
`PreToolDecision::modify(json!({"AbsolutePath": "/repo/README.md"}))`. The
harness runs builtins, MCP and custom tools on the replacement (verified on
0.1.23), so write the tool's own argument names.

Hooks are synchronous closures, and each call runs on a thread of its own,
so the turn deadline bounds them on any runtime: a hook still running when
the turn's budget runs out ends the turn with `AntigravityError::Timeout`,
whose `operation` names it. The hook's thread is not stopped; its result is
discarded when it returns. The thread is detached, so a hook still blocked
after a timeout holds up neither runtime shutdown (the end of
`#[tokio::main]`) nor process exit. It does keep running, and keeps what it
captured alive, until it returns, so keep hooks bounded. The thread enters
the turn's runtime, so `tokio::runtime::Handle::current()` works inside a
hook, and a hook with async work can block on it there:
`Handle::current().block_on(check(&call))`. Custom tools are bounded too,
with one limit; see the turn deadline under [Streaming](#streaming).

Arguments can also change meaning. 0.1.23 added `Append` to `create_file`:
`{Overwrite: false, Append: true}` now appends to an existing file, where
0.1.18 refused. A gate that allows `create_file` only when `Overwrite` is
false ("new files only") lets the model modify existing files on 0.1.23;
check `Append` too.

### Unrecognized tool confirmations

Harness-side builtins can pause in a *waiting* step until the client
confirms them (none observed doing so since 0.1.18 — see above); the pending
action's identity comes solely from which action field the step carries
(the confirmation request itself is an empty marker on the wire — verified
against the pinned harness proto). Two edge cases:

- **Pre-request notifications** (a step with *no* action payload at all,
  or only a `customTool` record) announce an upcoming host-side custom tool
  call. They are auto-approved
  regardless of policy, mirroring the reference SDK: the concrete call
  arrives separately and gets its own policy check, so nothing is bypassed.
- **Unknown actions** (a step whose action landed in the Evergreen `extra`
  map — e.g. a builtin newer than this client) **fail closed**: the
  confirmation is that tool's *only* gate, so it is approved only when a
  policy rule matches (wildcard `allow_all()`, or an exact rule naming the
  unknown wire field, e.g. `allow("deleteEverything")`) or the `on_pre_tool`
  hook allows it. A `warn!` records the unknown field names and the decision
  either way. This is stricter than the reference SDK, which auto-approves
  anything it cannot map.

`on_post_tool` observes completed custom tool calls (and harness-side
post-tool hook callbacks) for audit logging. `ToolOutcome.result` is the
**inner** tool result, not the `{"result": ...}` wire envelope the harness
receives: a scalar return `X` arrives as its string form (or `X` serialized
when non-string), and an object return is passed through serialized. Failures
populate `ToolOutcome.error` instead.

### Answering agent questions

The `ask_question` builtin lets the agent pause a turn to ask the user
questions (multiple-choice, optionally multi-select). Three things must line
up for a question to reach you:

1. **The builtin is enabled**, on the agent or a subagent. It is off in the
   default read-only set, and `spawn()` refuses an `on_questions` hook
   without it.
2. **The agent behavior is `Interactive`.** The harness default
   (autonomous) prompt tells the model nobody will answer, so it asks in
   prose instead of calling the tool; `spawn()` warns about this
   combination.
3. **Policy allows `ask_question`.** On the pinned harness (0.1.24, as on
   0.1.18) the call goes through the policies and the pre-tool hook like
   any other tool *before* the question is posed, so `deny_all()` alone
   blocks every question. (On 0.1.10 question requests bypassed the policy
   engine; they no longer do.) `ask_question` is also write-capable for the
   [safety gate](#safety-gate). The key-free
   `test_scripted_a_question_is_gated_like_any_tool_call` holds this.

Set an `on_questions` hook to answer the questions programmatically — route
them to a CLI prompt, a chat message, or policy code:

```rust,no_run
use genai_rs::antigravity::{
    AgentBehavior, AntigravityAgent, BuiltinTool, Capabilities, QuestionAnswer, QuestionReply,
    policy,
};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let agent = AntigravityAgent::builder()
    // ...
    // read_only() does not include AskQuestion — enable it explicitly.
    .with_capabilities(Capabilities::read_only().enable(BuiltinTool::AskQuestion))
    .with_agent_behavior(AgentBehavior::Interactive)
    // Deny by default, and allow the question tool explicitly: the policy
    // is consulted for it like any other call.
    .add_policy(policy::deny_all())
    .add_policy(policy::allow("ask_question"))
    .on_questions(|questions| {
        // Answer each question: pick the first choice, but never guess on
        // an unmodeled question type or one with no rendered choices.
        QuestionReply::Answers(
            questions
                .iter()
                .map(|q| {
                    if q.is_unknown_type() || q.choices.is_empty() {
                        QuestionAnswer::Unanswered
                    } else {
                        QuestionAnswer::Choices { selected: vec![0], freeform: None }
                    }
                })
                .collect(),
        )
    })
    .spawn()
    .await?;
# let _ = agent;
# Ok(())
# }
```

`QuestionReply::Cancel` sends the cancelled flag with no answers — "stop
asking"; what the harness then does with the in-flight turn is
harness-owned and not live-verified. A short answer list is padded with
`Unanswered`. (`Freeform(text)` is the ergonomic spelling of
a `Choices` answer with no selection and that freeform text — the two
produce identical wire.) Without a hook every question is answered
"unanswered" (with a `warn!`) so the harness never deadlocks — and since
the builtin is off by default, simply not enabling it means the agent
never asks.

A question whose *type* this crate doesn't model arrives with
`is_unknown_type()` true, empty text/choices, and the raw payload in
`extra` — prefer `Cancel` or `Unanswered` there over guessing (the
`is_unknown_type()` check in the snippet above is what routes that case
to `Unanswered` rather than selecting index 0 of an empty list).
`AgentQuestion::unknown(extra)` builds that fixture for unit tests.

The hook is synchronous, and the turn waits for it — don't block in it
waiting for a human. It runs on a thread of its own, so a slow answer no
longer stalls the runtime, but it still spends the turn's budget, and one
still blocked at the deadline ends the turn with `Timeout`. For interactive
flows, collect the answer out-of-band (chat reply, CLI prompt in another
task) into a channel and answer from `try_recv`, returning `Unanswered`
when nothing has arrived; the deadlock-avoidance fallback only covers the
hookless case.

## Lifecycle hooks

Beyond the tool and question hooks, every point the harness calls back at
has a setter. Each is a synchronous closure on a thread of its own, bounded
by the turn deadline like the rest:

| Setter | Fires | Its answer |
|--------|-------|------------|
| `on_session_start` | once, before `spawn()` returns | — |
| `on_session_end` | during `shutdown()` (not on drop) | — |
| `on_pre_turn` | before each turn, with the user's text; not consulted on the turns the agent starts itself, for a trigger, a timer or a background command (see [Background turns](#background-turns)) | `TurnDecision::Deny` fails the turn with `AntigravityError::Turn` of kind `TurnFailure::Denied`, the reason as its message; the agent stays usable |
| `on_post_turn` | as each turn ends with a response, with its text, before `chat` or the stream returns it | — |
| `on_tool_error` | when a tool call fails, a custom tool's included | `Some(text)` replaces the error the model sees |
| `on_compaction` | when the harness compacts the history | — |
| `on_stop` | when a turn is about to end | `StopDecision::Continue { reason }` adds `reason` as an instruction and calls the model again, in the same turn |

```rust,no_run
# use genai_rs::antigravity::{AntigravityAgent, StopDecision};
# let _builder = AntigravityAgent::builder()
.on_tool_error(|failure| {
    (failure.name == "run_command")
        .then(|| "Commands fail in this sandbox; read the files instead.".to_string())
})
.on_stop(|stop| {
    if stop.continuation_count < 1 && !stop.response_text.contains("DONE") {
        StopDecision::continue_with("Finish the task, then say DONE.")
    } else {
        StopDecision::Stop
    }
})
# ;
```

`on_stop` must stop eventually: check `continuation_count`, or the turn runs
until its deadline. The order within a turn: pre-turn (except on a turn the
agent starts itself), then the tool hooks and tool errors as calls happen, then
stop (again after each continue), then post-turn. Harness 0.1.24 consults stop
only when it is about to go idle, so a turn that ends with a background command
or another turn's subagent still at work skips it. Post-turn does not depend on
the harness: this client runs it for every turn that ends with a response, the
agent's own included, and not for one that failed or was cancelled.

The next message to the agent waits for `on_post_turn` too, so a hook that
itself waits on a `chat` with this agent holds both up until the turn timeout.
A turn cancelled while it waits only for that hook ends at once with its whole
response, and a session that ends does not wait for the hook.

A turn that is over on this side (cancelled, dropped, or past its
`with_turn_timeout`) runs no more hooks: its tool calls and pre-turn check
are refused and the rest are answered as if they were not set, so a stop
hook can't keep a halted turn going. A turn the agent starts itself runs
its hooks whether or not anyone reads it. Session hooks still run.

A hook that panics never takes the agent down: a gate (`on_pre_tool`,
`on_pre_turn`, a policy's condition or handler) denies, and the panic of
any other is logged.

## Custom tools — the same `#[tool]` functions as the Interactions API

`add_tool` takes the `<Name>Callable` that `#[tool]` generates, or a
`CallableFunction` of your own; `add_tool_service` takes a `ToolService`, whose
tools share state. The agent calls exactly what you add. When two tools have
one name, the last added wins, with a warning:

```rust,no_run
use genai_rs::antigravity::AntigravityAgent;
use genai_rs_macros::tool;

/// Returns the current weather for a city.
#[tool(city(description = "The city to get weather for"))]
fn get_weather(city: String) -> String {
    format!("Sunny and 22C in {city}")
}

# struct Orders;
# impl genai_rs::ToolService for Orders {
#     fn tools(&self) -> Vec<std::sync::Arc<dyn genai_rs::CallableFunction>> { Vec::new() }
# }
# let orders = Orders;
let builder = AntigravityAgent::builder()
    .add_tool(GetWeatherCallable)    // from #[tool]
    .add_tool_service(orders)        // a ToolService, or an Arc of a shared one
    // ...
    ;
# let _ = builder;
```

When the model calls a custom tool, the crate checks policies, executes your
function, and replies to the harness automatically. A tool that returns `Err`
or panics is a failed call: `on_tool_error` fires, the model reads the error,
and the turn goes on. An `Ok` value is a result, whatever it says.

## MCP servers

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, McpServer, policy};

let builder = AntigravityAgent::builder()
    .add_mcp_server(McpServer::stdio("uvx", ["mcp-server-git"]).with_name("git"))
    .add_mcp_server(McpServer::http("http://localhost:8931/mcp").with_name("tickets"))
    .add_policy(policy::deny_all())
    .add_policy(policy::allow("mcp_git_status"))    // per-tool policy target
    // ...
    ;
# let _ = builder;
```

The harness owns the MCP connections and tool execution; your policies see
the calls as `mcp_<server>_<tool>`.

By default the harness lists a server's tools in its prompt and the model
reaches them through `call_mcp_tool`, which keeps a large server's schemas
out of the context. `McpServer::with_force_all_tools_eager(true)` declares
them by name instead. `with_mcp_max_output_bytes(n)` sets the size past
which the harness writes an MCP tool's output to a file and gives the model
the path (harness default 4096 bytes).

The harness connects to a server and lists its tools on the first turn,
not in `spawn()`. On harness 0.1.23, `McpServer::with_timeout_seconds(n)`
bounds both that load, where a server slower than it fails the turn and
ends the session (`AntigravityError::Turn` of kind
`TurnFailure::Trajectory`, whose message names the server), and each tool
call, where a slower call comes back to the model as an error.

## Subagents

Static subagents run in their own trajectory with their own instructions and
tool set; the parent model delegates to them through the `invoke_subagent`
builtin. That builtin is **off** in the default read-only capability set, and
`spawn()` refuses a subagent without it. It is write-capable, so enabling it
requires a policy or pre-tool hook (the spawn-time safety gate):

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, BuiltinTool, Capabilities, Subagent, policy};
# use genai_rs_macros::tool;
# /// Classifies a finding's severity.
# #[tool(category(description = "The finding's category"))]
# fn severity_classifier(category: String) -> String { category }

let builder = AntigravityAgent::builder()
    .add_tool(SeverityClassifierCallable)   // parent registration
    .add_subagent(
        Subagent::new("auditor")
            .with_description("Audits one file for security issues.")
            .with_system_instructions("Focus on injection vectors.")
            .with_capabilities(Capabilities::read_only()) // the default
            .add_tool("severity_classifier"),             // reference by name
    )
    .with_capabilities(Capabilities::read_only().enable(BuiltinTool::InvokeSubagent))
    .add_policy(policy::allow_all())
    // ...
    ;
# let _ = builder;
```

Rules (matching the reference SDK):

- **The agent's gates hold for its subagents' tool calls**: your policies,
  the `on_pre_tool` hook, `policy::auto()`, workspace containment, and the
  agent's `run_command` sandbox (set in a subagent's own capabilities,
  `with_sandbox` does nothing). So a deny-by-default policy set must also
  allow the tools your subagents use. Scripted tests pin each gate; the
  probes are recorded in `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`. **Harnesses
  before 0.1.24 skipped all but the sandbox**, so
  there `spawn()` refuses subagents beside any of the others. It can tell
  only for a harness installed as a wheel: a copy placed by hand gets no
  such check. Enabling
  `invoke_subagent` also offers the harness's built-in `research` subagent,
  even with no subagent added.
- **Custom tools are referenced by name** and must also be registered on the
  parent agent (`add_tool` / `add_tool_service`) — subagent custom-tool
  calls dispatch through the parent's registry. `spawn()` validates the
  references (and name uniqueness) and fails with `AntigravityError::Config`
  on a dangling one.
- Subagent `with_system_instructions` follow the parent's rules: a string
  is added to the harness's subagent prompt, `SystemInstructions::custom`
  replaces it.
- Subagent capabilities default to the read-only builtin set.
  `invoke_subagent` inside a subagent needs `with_max_subagent_depth(2)` or
  more on the agent (the harness default is one level); `spawn()` refuses it
  otherwise.
- `Subagent::with_model(name)` runs a subagent on another model, through
  the parent's endpoint. `with_allowed_subagents([..])` on the agent or a
  subagent limits which subagents it may invoke (names are checked at
  `spawn()`), and `Subagent::with_skills(SubagentSkills::none())` (or
  `inherit()`, `from_paths(..)`) sets which skills it sees.
- Subagent activity surfaces in streams as `AgentEvent::ToolAction` with
  `ToolAction::InvokeSubagent`, plus the subagent trajectory's own deltas.
  Each event's `trajectory` says whose it is, and
  `AgentEvent::SubagentState` reports a subagent's state as it changes (see
  [Trajectories](#trajectories)). `ToolAction::subagent_name()` exposes the invoked subagent's
  name **if the harness reports it** — harnesses 0.1.5 through the pinned
  0.1.24 emit an empty `invokeSubagent` action (verified via `LOUD_WIRE`
  and the live `test_antigravity_subagent_is_actually_invoked`), so it is
  `None`; the name is visible only in the pre-tool hook's arguments
  (`Subagents[].TypeName`).
- Enabling the subagent builtin exposes `invoke_subagent`,
  `manage_subagents` and `send_message`. The harness would also offer
  `define_subagent`, with which the model writes subagents of its own at
  runtime; it is **off** unless you call `with_define_subagent_tool(true)`
  (D-023). The harness offers it only beside `invoke_subagent`: the
  setter alone adds no tool.

## Streaming

```rust,no_run
use futures_util::StreamExt;
use genai_rs::antigravity::{AgentEvent, ErrorSeverity};

# async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
let mut turn = agent.start_turn("Refactor src/lib.rs");
while let Some(event) = turn.next().await {
    match event? {
        AgentEvent::TextDelta { text, .. } => print!("{text}"),
        AgentEvent::ThinkingDelta { .. } => {}
        AgentEvent::ToolAction { action, decision, trajectory } => {
            // `decision` distinguishes executed from policy/hook-denied
            // actions; `trajectory` says whether a subagent ran it.
            eprintln!("[harness tool] {action:?} ({decision:?}) in {trajectory:?}");
        }
        AgentEvent::ToolCallDispatched { name, .. } => eprintln!("[custom tool] {name}"),
        AgentEvent::Finished(response) => { println!(); break; }
        // Transient errors are harness-internal noise (the turn usually
        // continues); only `Severe` ones matter. Turn-ending failures
        // arrive as `AntigravityError::Turn` from the turn, whatever
        // events came before.
        AgentEvent::Error { message, severity, .. } => match severity {
            ErrorSeverity::Severe => eprintln!("[error] {message}"),
            _ => {} // ignore transient noise
        },
        _ => {} // non-exhaustive
    }
}
# Ok(())
# }
```

`start_turn` returns an `AgentTurn` at once. It is a stream of events, and
`turn.response().await` waits for the end instead. The turn runs on a task of
the agent's own, so it makes progress while your code does something else,
and events you have not read wait for you. An `AgentTurn` owns what it needs:
move it to another task if you like.

`chat`, `start_turn` and every other method take `&self`, so tasks can share
one agent in an `Arc`. Messages are sent to the agent one at a time, in
order: one sent while the agent is at work waits, and is answered after the
turn before it. The exception is a turn that waits on its subagents. It lets
the next message through, which may then be answered first, and cancelling
that one ends both (see [Cancelling](#cancelling)).

That exception has a rare cost, a race in harness 0.1.24. A message that
arrives within milliseconds of a subagent reporting back can be dropped by the
harness, which then ends the session. The message's turn fails with
`TurnFailure::Trajectory`, saying that the model was never asked. If you
cannot risk that, wait for a turn that delegates to end before you send the
next message.

### Event decisions, trajectory identity, and error severity

- **`ToolAction { action, decision, trajectory }`** — `decision` is a
  `ToolDecision` (`Allowed`, or `Denied { reason }`): a policy- or
  hook-blocked harness action is otherwise indistinguishable from an executed
  one. A call blocked at the pre-tool hook never ran, so there is no action
  record for it: the harness reports it as an error step with none, which
  arrives as `ToolAction::Denied { name, args }` (the call as the hook saw
  it) marked `Denied` with the reason this client sent (the bridge matches
  the step against its own verdict).
- **`TextDelta` / `ThinkingDelta`** carry the model's own output only.
  Every step streams a `textDelta` — including the echo of your input and
  each tool step's one-line label (`"Weather check"`) — so text deltas are
  taken only from model steps directed at the user (the reference SDK's
  filter), and thinking deltas from any model step. A step in an error
  state streams nothing: 0.1.23 puts a denial's message in such a step's
  delta.
- **`Error { message, severity, trajectory }`** — `severity` is an `ErrorSeverity`.
  Transient errors are harness-internal noise (retried internally; the turn
  usually continues) — essentially every error event today. Not always: a
  model call whose retries ran out arrives as a `Transient` event just
  before the turn fails with `TurnFailure::ModelBackend` and the session
  ends. `Severe` marks a serious mid-turn error that did not end the turn,
  such as a subagent's model call refused with a 400, 401 or 403. Whether the turn failed is decided
  by its result: turn-*ending* failures surface as `AntigravityError::Turn`
  from `chat` or the turn, never as this event alone.

### Trajectories

A subagent works on a trajectory of its own, beside the agent's, and their
events interleave in the turn that delegated. Each event's `trajectory` is a
`TrajectoryRef`: the `id` (the agent's own is its `conversation_id()`) and
`is_subagent`. Both are `None` when the harness did not say, which does not
mean the agent's own. `AgentEvent::SubagentState` carries a subagent's id,
its parent's, its depth and its new state. The harness reports no reliable
link from an id to a subagent's name, so there is none here. A hook's
arguments carry the `trajectory_id` of the call too.

### What a turn covers

`chat` resolves once the agent has answered. Subagents are waited for: their
work is part of the answer. One that fails does not fail the turn: the error
arrives as an event and in `response.errors()`, the agent's model is told of
it, and its answer is the turn's. A timer or background command the agent has set
is not: `response.has_pending_tasks()` says there is one, and what it leads
to is a turn of its own (see [Background turns](#background-turns)). When
such a wake arrives together with your message, the model answers both in one
reply. Your turn gets it, and `response.shared_with()` names what it was
shared with. So it is when a subagent finishes just as another message
arrives: one reply covers the subagent's result and that message, and both
turns say that they shared it.

### Cancelling

```rust,no_run
# async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
let turn = agent.start_turn("Write a long essay.");
let cancel = turn.cancel_handle();
tokio::spawn(async move {
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    cancel.cancel();
});
let response = turn.response().await?;
if response.was_cancelled() {
    println!("so far: {}", response.text());
}
# Ok(())
# }
```

A cancelled turn ends with a response of what it had produced, not an error.
A cancel belongs to its turn:

- before the turn's message is sent, it drops the message;
- once the message is on its way, it cannot be taken back: the turn ends at
  once, and the harness is halted as it takes the message up;
- while the turn runs, it aborts the turn's custom tools and leaves its hooks
  behind, refuses the calls they were to answer and those the harness still
  makes for it or its subagents, however late, and halts the harness;
- once the turn is over, it does nothing, whatever the agent is doing then.

**Dropping** a `chat` future (an outer `tokio::time::timeout`, a losing
`select!` branch) or an `AgentTurn` before its end cancels the turn the same
way. To let a turn run on unread, call `turn.detach()`; an error it then
fails with is logged with `warn!`, not returned.

The harness has one halt, for the whole session. Stopping a turn therefore
also stops the timers and background commands the agent has set, daemons
included, and every other turn whose message the harness has and has not
answered: one waiting on its subagents, or one just sent. Those report
`was_cancelled()` too, and their custom tools are aborted. Their messages are
not sent again; send one again yourself if you still want its answer.

An async tool stops at its next `.await`. A tool whose body **blocks its
thread** (a synchronous `#[tool]` fn doing blocking I/O or
`std::thread::sleep`) and a hook cannot be stopped: each is abandoned, runs
to its end, and its result is discarded. Every tool call and hook runs on a
thread of its own, so one that blocks holds up neither the turn nor your
runtime's workers. Dropping the runtime (the end of `#[tokio::main]`) does
wait for a blocking tool body, so bound such a tool yourself.

A cancelled turn ends when the harness has stopped, or after five seconds if
it has not. The next message always waits for it to stop, since one that
reaches a run being halted ends the session. It also waits for the harness to
take up a message whose turn was stopped, since the two replies could not be
told apart otherwise. A harness that does not stop within 35 seconds, or is
not working and leaves such a message for 30, ends the session: what is
pending fails with `ConnectionClosed`, which says why. The key-free tests in
`tests/antigravity_scripted/cancel.rs` stop a turn each way, with a tool
hanging, a pre-tool, stop or post-turn hook pending or the model slow, and
check that the next two chats get their own replies.

On the wire, every harness from 0.1.10 through the pinned 0.1.24 answers a
halt with `STATE_FULLY_IDLE`, the state of a natural end, not
`STATE_CANCELLED`; the crate marks the response from its own request.
`AntigravityError::Turn` of kind `TurnFailure::Cancelled` is the outcome when
the harness cancels a turn of its own accord.

### The turn timeout

`with_turn_timeout(Duration)` bounds each turn's wall-clock time. A turn past
it is stopped, as by a cancel, and fails with `AntigravityError::Timeout`.
The deadline is absolute, stamped when `chat` or `start_turn` is called, and
covers everything up to the answer:

- the wait behind the turns before it;
- your custom tools and hooks: one that hangs is named in the `Timeout`'s
  `operation` (`agent turn (custom tool 'x' was still running at the
  deadline)`);
- every message to the harness in the turn: a harness that has stopped
  reading fails the turn on time (`agent turn (the harness did not take the
  message)`), however large the prompt.

A turn the agent starts itself has the same budget, from when it begins.
Time your code spends between reads of an `AgentTurn` does not slow the turn
down, so a consumer that pauses mid-turn needs no longer timeout.

Messages outside a turn have bounds of their own: the initialization in
`spawn()` and the session-end request in `shutdown()` 30 seconds each, the
close in `shutdown()` half a second, and any other send (a halt, a trigger's
message, a message in a turn with no timeout) 30 seconds.

A message half-taken cannot be withdrawn, and nothing can follow it. So when
one passes its bound (the turn's deadline, or 30 seconds if that is later),
the session ends: `is_alive()` turns false, and the turns behind it fail with
`ConnectionClosed`.

**Turns are bounded by default** — `DEFAULT_TURN_TIMEOUT`, 300s — so you get
an error rather than a hang without opting in. An unbounded turn does not
*fail* when the harness stops signalling completion; it hangs, which is
strictly less diagnosable than an error and looks identical to latency from
the outside. That is not hypothetical, and it has happened twice: harness
0.1.10 renamed the terminal trajectory state, and 0.1.18 started rejecting
the user-message shape this crate sent. Both times every turn ran on with
no error, no failed parse, and nothing in this crate's logs.

Raise it for agents that legitimately run long (deep subagent trees, many
tool calls), lower it for interactive use where a stall should surface fast,
or remove it deliberately:

```rust,no_run
# use genai_rs::antigravity::AntigravityAgent;
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let agent = AntigravityAgent::builder()
    .without_turn_timeout()  // runs until the harness ends the turn
    .spawn().await?;
# let _ = agent;
# Ok(())
# }
```

## Token usage

`response.usage()` is what that turn used, its subagents included.
`agent.total_usage()` is the session's sum, a resumed conversation's earlier
use included, and `agent.usage_by_trajectory()` splits it by trajectory id, one
for the agent (`conversation_id()`) and one for each subagent. Both can be read
at any time, also after a turn failed or the session ended:

```rust,no_run
# async fn run(agent: genai_rs::antigravity::AntigravityAgent) -> Result<(), Box<dyn std::error::Error>> {
if let Err(error) = agent.chat("Audit this repo.").await {
    let spent = agent.total_usage().and_then(|usage| usage.total_token_count);
    eprintln!("failed after {} tokens: {error}", spent.unwrap_or(0));
}
# Ok(())
# }
```

A turn's share is what the harness reported while the turn was at work. A
subagent's goes to the turn that delegated, even when another turn is running.

## Structured output

`structured_output()` is the agent's own result; a subagent's is not
reported as the agent's.

```rust,no_run
# use genai_rs::antigravity::AntigravityAgent;
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let agent = AntigravityAgent::builder()
    .with_response_schema(serde_json::json!({
        "type": "object",
        "properties": {"severity": {"type": "string"}},
        "required": ["severity"]
    }))
    // ...
    .spawn().await?;

let response = agent.chat("Audit this repo.").await?;
if let Some(value) = response.structured_output() {
    println!("severity = {}", value["severity"]);
}
# Ok(())
# }
```

## Early stops

A turn the harness stops early — the model backend's quota exhausted, or a
harness-side budget exceeded — still *finishes*: it ends in the same
terminal state as a completed turn, so the only symptom would be a short or
empty `text()`. The harness attaches a reason, as it has since 0.1.18,
surfaced as `ChatResponse::stop_reason()`
(`Some(StopReason::MaxToolCallsExceeded)`, `Some(StopReason::QuotaExhausted)`,
...; `None` for a normal completion).
Budgets are set with `with_budget` (see below).

## Model and harness options

Every harness option the Python SDK has, and what this crate does with
each, is in the parity table of `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`. The
model options need `with_api_key`, since they travel in the model config:

```rust,no_run
use genai_rs::antigravity::{
    AntigravityAgent, Budget, BuiltinTool, Capabilities, InlineSkill, RetryConfig,
    RunCommandOptions,
};
use genai_rs::{ServiceTier, ThinkingLevel};
use std::time::Duration;

# let key = String::new();
let builder = AntigravityAgent::builder()
    .with_api_key(key)
    .with_thinking_level(ThinkingLevel::High)        // generationConfig.thinkingConfig
    .with_service_tier(ServiceTier::Flex)            // the request's serviceTier
    .with_max_output_tokens(8192)                     // per model call; harness default 65535
    .add_model_header("x-team", "search")             // every model request
    .with_image_model("…")                            // for generate_image
    .with_budget(Budget::new().with_max_tool_calls(50).with_max_total_tokens(500_000))
    .with_retry(RetryConfig::new().with_max_api_retries(5))
    .with_compaction_threshold(200_000)               // tokens of history
    .with_tool_output_truncation(4_000)               // tokens per tool output
    .add_inline_skill(InlineSkill::new("changelog", "How to write an entry.", "…"))
    .with_capabilities(
        Capabilities::read_only()
            .enable(BuiltinTool::RunCommand)
            .with_run_command(RunCommandOptions::new().with_timeout(Duration::from_secs(60))),
    )
    // ...
    ;
# let _ = builder;
```

- **Image model**: with `BuiltinTool::GenerateImage` enabled the bridge
  configures `DEFAULT_IMAGE_MODEL` unless `with_image_model` names another.
  Without an image model the harness fails every `generate_image` call.
- **Budgets** cap model calls, tool calls and tokens counted from the
  start of the conversation, a resumed one included
  (`BudgetScope::Lifetime`, the default), or from when this session
  started or was resumed (`ForwardLooking`). A turn that reaches one ends
  early with its `stop_reason`.
- **Retries**: `RetryConfig::new().with_max_api_retries(0)` fails a turn on
  the first 503, as `TurnFailure::ModelBackend { status: 503 }`, which ends
  the session too: spawn a new agent after it (see [Errors](#errors)).
  `RetryConfig::benchmark()` is the Python SDK's preset for long evaluation
  runs.
- **Compaction** costs a model call that writes the summary
  (`on_compaction` sees it). The threshold must leave room for the
  harness's own prompt and tools (about 5,700 tokens with the read-only
  tools), or the turn after the compaction fails. The harness compares it
  with the prompt tokens the model reports.
- **Inline skills** and `add_skills_path` cannot be combined: the harness
  takes skills from one source or the other.
- **`run_command`**: `RunCommandOptions::with_timeout` kills a command
  that runs longer; `with_daemons(true)` offers the model `IsDaemon` for
  dev servers and watchers; `with_sandbox(true)` runs commands in the OS
  sandbox (`AntigravityAgent::sandbox_status()` says whether there is one,
  and `spawn()` warns when there is not). Where there is none, as on
  GitHub's Ubuntu 24.04 runners, a sandboxed command fails rather than
  running unsandboxed.
- **`with_session_continuation`**: `SessionContinuation::Resume` makes
  `spawn()` fail when the conversation id is not saved, or when there is no
  `with_save_dir`; `CreateOnly` when it is saved.
- **`add_harness_env(key, value)`** sets an environment variable for the
  harness, which `run_command` commands and stdio MCP servers inherit.
- **Your API key stays out of that environment.** With `with_api_key`, the
  harness starts without `GEMINI_API_KEY` and `GOOGLE_API_KEY`, so a command
  the model runs cannot read them. A command that does need a key gets it
  with `add_harness_env("GEMINI_API_KEY", key)`.

## Triggers

Triggers inject a message into the conversation without a user turn, via
the protocol's `automated_trigger` event (mirroring the reference SDK's
`TriggerRunner`). Three kinds: an interval, a file watch, and any async
function of your own:

```rust,no_run
use futures_util::StreamExt;
use genai_rs::antigravity::{AntigravityAgent, TriggerConfig, triggers};
use std::time::Duration;

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
# let (_jobs, mut queue) = tokio::sync::mpsc::channel::<u32>(8);
let agent = AntigravityAgent::builder()
    .add_trigger(TriggerConfig::new(
        "Check the queue for new items and summarize them.",
        Duration::from_secs(300),
    ))
    .add_custom_trigger(triggers::on_file_change(
        "/repo/docs",
        Duration::from_secs(2),
        |changes| Some(format!("{} doc file(s) changed; check the links.", changes.len())),
    ))
    .add_custom_trigger(|ctx| async move {
        while let Some(job) = queue.recv().await {
            ctx.send(format!("Process job {job}.")).await?;
        }
        Ok(())
    })
    .spawn().await?;

// Read the turns the triggers start. `chat` works beside this.
let mut turns = agent.background_turns();
while let Some(turn) = turns.next().await {
    println!("{}", turn.response().await?.text());
}
# Ok(())
# }
```

The file watch polls every `poll_interval` (an interval under 10 ms, zero
included, polls every 10 ms), comparing each file's size and
modification time (no OS watcher, so no extra dependency), and skips the
directories the Python SDK's `watchfiles` filter skips (`.git`,
`node_modules`, virtualenvs, caches). A watched path that is a symbolic
link is followed, as `watchfiles` follows its root; links below it are
not. A poll that cannot read part of the tree (a permission error on a
directory under the path) is skipped, with a warning naming that
directory, rather than reporting the files there deleted, so a directory
that stays unreadable holds every change back until it reads again. If
part of the tree cannot be read when `on_file_change` is called, the first
poll that reads all of it becomes the baseline, and changes made before it
are not reported. Changes made while a turn runs are held until the
agent is idle and handed to the callback as one batch, the net change
since the last batch.

Delivery semantics (see `antigravity::triggers` for details):

- The first firing happens after the first interval elapses, not
  immediately. A `TriggerConfig` interval must be non-zero (`spawn()`
  validates); a file watch's `poll_interval` is raised to 10 ms instead.
- An empty message is refused, by `spawn()` for a `TriggerConfig` and by
  `TriggerContext::send` for a custom trigger: the harness would end the
  session on it.
- A trigger can fire before the first turn on harness 0.1.23, which runs it
  as a normal turn. Harnesses 0.1.10 and 0.1.18 aborted the agent run
  instead (`earliest step index is out of bounds: 0 vs 0`) and closed the
  WebSocket, so the session died; on those, give the conversation one real
  turn first.
- A firing is delivered **only while the agent is at rest**. If it comes due
  mid-turn, it waits behind that turn and the messages already queued, and
  missed intervals collapse into a single delivery (no backlog after a long
  turn).
- Trigger tasks stop cleanly on `shutdown()` and on drop — no zombie
  timers. A failed delivery (session closed) ends that trigger's task; other
  triggers and the session are unaffected.
- A delivered message starts a turn of the agent's own, which
  [`background_turns`](#background-turns) yields. A `chat` sent meanwhile
  waits for it to end.
- `on_pre_turn` does not see a trigger's turn (see
  [Background turns](#background-turns)): decide in the trigger whether to
  send.

## Background turns

The agent starts turns without a message of yours: when a trigger sends it
one, a timer it set fires (`BuiltinTool::Schedule`), or a background command
it started ends.
`agent.background_turns()` is a stream of those, each an `AgentTurn` whose
`origin()` is a `TurnOrigin`: `Trigger`, `Task { id }`, or `Unknown` for a
sender this crate does not recognize.

- They run whether or not anyone subscribes, with their tools, hooks and
  policies, under the turn timeout. Without a subscriber their events are
  discarded.
- From the call on, every turn is delivered, however late it is read. One
  that had begun before is not.
- **`on_pre_turn` does not see them.** The harness runs these turns without
  asking it, though their tool, stop and post-turn hooks run, so a pre-turn
  gate (a turn budget, say) misses them. `spawn()` logs a warning when the
  hook is set beside a trigger or `schedule`. Nothing limits the timers
  themselves (see [Built-in tools](#built-in-tools-capabilities)).
  `test_scripted_a_trigger_turn_skips_the_pre_turn_hook` fails the day the
  harness starts consulting it.
- There is one subscriber at a time: a second call takes over, and the first
  stream ends.
- Dropping a yielded turn before its end cancels it, with the session-wide
  halt described under [Cancelling](#cancelling); `detach()` lets it run.
  Dropping the stream lets the turns it has not yielded run on.
- A turn whose failure ended the session ends the stream after it. Unread,
  such a failure shows as `is_alive()` turning false and in the message of
  every later turn's error.

`examples/antigravity/proactive_agent` reads them beside `chat`.

## Several agents

A program can run a team: each agent is a harness process of its own, with
its own conversation, tools, policies and turns, and nothing is shared
between two of them but what your code shares. Give them a way to work
together through their tools:

```rust,no_run
use futures_util::StreamExt;
use genai_rs::antigravity::{AntigravityAgent, Capabilities, policy};
use genai_rs::{
    CallableFunction, FunctionDeclaration, FunctionError, FunctionFuture, ToolService,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;

/// One agent's tools. Whose they are is set here, not said by the model.
struct TeamTools {
    member: &'static str,
    reviews: mpsc::UnboundedSender<String>,
}

impl ToolService for TeamTools {
    fn tools(&self) -> Vec<Arc<dyn CallableFunction>> {
        vec![Arc::new(RequestReview {
            member: self.member,
            reviews: self.reviews.clone(),
        })]
    }
}

struct RequestReview {
    member: &'static str,
    reviews: mpsc::UnboundedSender<String>,
}

impl CallableFunction for RequestReview {
    fn declaration(&self) -> FunctionDeclaration {
        FunctionDeclaration::builder("request_review")
            .with_description("Queues a finding for the reviewer. Returns at once.")
            .add_parameter("finding", json!({"type": "string"}))
            .with_required(vec!["finding".to_string()])
            .build()
    }

    fn call(&self, args: Value) -> FunctionFuture<'_> {
        Box::pin(async move {
            let finding = args["finding"]
                .as_str()
                .ok_or_else(|| FunctionError::ArgumentMismatch("missing 'finding'".into()))?;
            // Queue it: awaiting the reviewer's `chat` here would hold this
            // agent's turn for the whole of the reviewer's.
            self.reviews
                .send(format!("{} asks you to review: {finding}", self.member))
                .map_err(|error| FunctionError::ExecutionError(error.into()))?;
            Ok(json!({"queued": true}))
        })
    }
}

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let (reviews, mut inbox) = mpsc::unbounded_channel::<String>();

let investigator = |member| {
    AntigravityAgent::builder()
        .add_workspace("/path/to/logs")
        .add_policy(policy::deny_all())
        .add_policy(policy::allow("view_file"))
        .add_policy(policy::allow("request_review"))
        .add_tool_service(TeamTools { member, reviews: reviews.clone() })
        // ...
};
let (orders, payments, reviewer) = tokio::try_join!(
    investigator("orders").spawn(),
    investigator("payments").spawn(),
    AntigravityAgent::builder()
        .with_capabilities(Capabilities::none())
        // Each queued request is a turn of the reviewer's own.
        .add_custom_trigger(move |ctx| async move {
            while let Some(request) = inbox.recv().await {
                ctx.send(request).await?;
            }
            Ok(())
        })
        .spawn(),
)?;

let mut verdicts = reviewer.background_turns();
let (a, b) = tokio::try_join!(
    orders.chat("Find the first failure in orders.log and request a review."),
    payments.chat("Find the first failure in payments.log and request a review."),
)?;
println!("{}\n{}", a.text(), b.text());
if let Some(turn) = verdicts.next().await {
    println!("{}", turn.response().await?.text());
}
# Ok(())
# }
```

- **One `ToolService` per agent holds its identity.** Every agent's
  `request_review` looks the same to the model, and the tool knows whose it
  is. A name taken as an argument is whatever the model writes, so one agent
  could act as another.
- **A tool should queue work for another agent, not await its `chat`.** The
  caller's turn would last as long as the other's, under its own turn
  timeout. And an agent answers one message at a time: if the other agent's
  tool calls back, each waits for the other until a timeout ends one. Let the
  tool put the work on a queue and return; a [custom trigger](#triggers) on
  the receiving agent, or a task of yours that calls its `chat`, takes it
  from there.
- **Shared state is an `Arc` you put in each service.** Tools of different
  agents run at the same time, so change it under a lock, and do not hold a
  lock across an `.await`.
- **Each agent is accounted for on its own.** `total_usage()`, `Budget`,
  `is_alive()`, a cancel and `shutdown()` are all one agent's. When one's
  session ends, the others go on.

A [subagent](#subagents) is the lighter choice when one agent delegates and
waits: it shares the agent's process, its tools and its gates.

`examples/antigravity/task_board` is a whole team: a lead woken by a shared
board, workers whose leases outlive a crash, and reviewers.

## Session persistence and resume

```rust,no_run
# use genai_rs::antigravity::AntigravityAgent;
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
// First run:
let agent = AntigravityAgent::builder()
    .with_save_dir("/var/lib/myapp/agent-sessions")
    .spawn().await?;
let id = agent.conversation_id().unwrap().to_string();
agent.shutdown().await?;   // shutdown() persists the trajectory

// Later:
let agent = AntigravityAgent::builder()
    .with_save_dir("/var/lib/myapp/agent-sessions")
    .with_conversation_id(id)
    .spawn().await?;
println!("restored {} steps", agent.initial_history().len());
# Ok(())
# }
```

`with_save_dir` is where the harness keeps conversations;
`with_app_data_dir(dir)` sets the harness's own application data
directory. Unset, the field is left out of the handshake and the harness
uses its default.

## Debugging

### Diagnosing protocol drift

Four signals exist specifically for the failure mode described under
[Version pinning](#version-pinning) — a harness that speaks a dialect this
build only partly understands, which otherwise presents as "the agent just
didn't do anything":

| Signal | What it tells you |
|--------|-------------------|
| `protocol::drift_report()` | Every unrecognized wire value seen, as `"EnumName=WIRE_VALUE" -> count`. Empty is healthy. Process-wide and cumulative; `clear_drift_report()` resets it. |
| The `warn!` on `shutdown()` | The same aggregate, logged once at the natural end of a session, so it does not scroll past like the per-value warns do. |
| `AntigravityError::Timeout` | When a turn times out having seen unrecognized *main-trajectory* states, or after the harness logged that it could not unmarshal something this session sent, the `operation` field names the cause and points at `SUPPORTED_HARNESS_VERSION` instead of reporting an undifferentiated stall. It also names a known version mismatch, and a custom tool or hook of yours that was still running. |
| `AntigravityAgent::harness_version()` and the spawn-time `warn!` | The installed wheel's version, when it differs from `SUPPORTED_HARNESS_VERSION`. |

Programmatic check, for anything long-running:

```rust,no_run
let drift = genai_rs::antigravity::protocol::drift_report();
if !drift.is_empty() {
    eprintln!("harness sent values this build does not model: {drift:?}");
}
```

CI runs a stronger version of this: `test_antigravity_protocol_enums_have_not_drifted`
diffs the installed wheel's protobuf descriptor against the crate's wire
enums and fails naming any value the harness can send that the crate does
not model. It also checks that every field the crate reads or writes by
hand still exists, and still has the *type* the crate encodes — the check
that catches a field keeping its name while changing shape, as
`InputEvent.userInput` did in 0.1.18. That is what turns a renamed enum or
a reshaped message from a silent hang into a red test.

A turn that times out also names the harness-side cause when there is
one: unrecognized main-trajectory states, or a line on the harness's
stderr saying it failed to unmarshal a message this session sent.

### Another model host, or a scripted one

`with_gemini_base_url(url)` points the harness's model calls at another
Gemini API host — a gateway or recording proxy — instead of
`generativelanguage.googleapis.com`. The harness calls
`{url}/v1beta/models/<model>:streamGenerateContent?alt=sse` with the key
in `x-goog-api-key`. It needs a non-empty `with_api_key`: without a
configured key, or with an empty one, the harness falls back to its own
environment's `GEMINI_API_KEY` and sends that to the custom host (harness
0.1.23), so `spawn()` refuses the combination. It also refuses
`add_harness_env` with either key variable there.

Pointed at a local server that answers with scripted `streamGenerateContent`
events, the real harness runs real builtins, hooks, policies, containment,
triggers and cancellation against a "model" that does exactly what a test
says, with no API key. That is how `tests/antigravity_scripted.rs` works
(see `docs/TESTING.md`):

```rust,no_run
# use genai_rs::antigravity::AntigravityAgent;
# struct FakeGemini;
# impl FakeGemini { fn base_url(&self) -> String { String::new() } }
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
# let (fake, dir) = (FakeGemini, std::env::temp_dir().display().to_string());
let agent = AntigravityAgent::builder()
    .with_api_key("placeholder")             // never a real key here
    .with_gemini_base_url(fake.base_url())   // tests/common/fake_gemini.rs
    .add_workspace(dir)
    .spawn()
    .await?;
# let _ = agent;
# Ok(())
# }
```

### Wire inspection

The Antigravity client feeds the crate's canonical wire-inspection layer
(`genai_rs::wire`). `LOUD_WIRE=1` pretty-prints everything to stderr:

- `HARNESS <path> (pid N)` — process spawn,
- `WS Send` / `WS Receive` — every proto-JSON message,
- `STDERR:` — every harness diagnostic line.

```bash
LOUD_WIRE=1 cargo run --example antigravity_agent --features antigravity
```

`LOUD_WIRE=1` is the right default for a single HTTP request and the wrong
one for a harness session: a few turns produce thousands of pretty-printed
lines, and finding the message that matters means grepping raw JSON out of
the scrollback. So `LOUD_WIRE` also takes a comma-separated filter.

| Value | Keeps |
|-------|-------|
| `1`, `true`, `yes`, `on`, `all`, or empty | Everything (unchanged) |
| `harness` | Spawn and stderr lines |
| `ws` | Every WebSocket message |
| `request`, `response`, `sse`, `upload` | The HTTP-side categories |
| *any other token* | WebSocket messages whose top-level key matches |
| `summary` | Modifier: one line per event instead of full bodies |

The last two are what make a session readable. Selectors name the proto
oneof arm — `stepUpdate`, `toolCall`, `userInput`, `trajectoryStateUpdate`
— matched case-insensitively, and envelope bookkeeping (`seqNum`,
`timestampMicros`) is ignored so it cannot match everything.

```bash
LOUD_WIRE=summary                  # the whole session, one line per message
LOUD_WIRE=toolCall,summary         # just the tool traffic, one line each
LOUD_WIRE=trajectoryStateUpdate    # why a turn will not finish
LOUD_WIRE=callHookRequest          # what every tool gate is handed
LOUD_WIRE=harness                  # spawn + stderr only, no protocol noise
```

`LOUD_WIRE=summary` renders each message as its payload keys, which is
usually enough to see the shape and order of a turn; drop to a selector
once you know which message you want in full. The same filtering is
available programmatically via `wire::WireFilter` and
`LoudWirePrinter::with_filter`.

For programmatic capture, register inspectors on the builder — the
`WireEvent` variants are `HarnessSpawn`, `WsSend`, `WsReceive`, and
`HarnessStderr`, sharing one correlation id per harness session:

```rust,no_run
use genai_rs::antigravity::AntigravityAgent;
use genai_rs::wire::TracingForwarder;
use std::sync::Arc;

// Visible with RUST_LOG=genai_rs::wire=debug once your program installs a
// tracing subscriber (docs/LOGGING_STRATEGY.md).
let builder = AntigravityAgent::builder()
    .add_wire_inspector(Arc::new(TracingForwarder::new()))
    // ...
    ;
# let _ = builder;
```

An inspector is called on the task that reads the harness, so it must not
block: the harness ends a session left unread for about five seconds. Hand
slow work to a thread or a channel. One that panics is logged, and the
session goes on.

The errors of a harness that fails to start or goes away
(`HandshakeFailed`, `InitFailed`, `ConnectionClosed` and `HarnessExited`)
carry the tail of its stderr — that is where the harness explains itself
(e.g. `no text model configuration provided`). [Errors](#errors) says when
each is raised.

## Errors

`AntigravityError` is structural (`#[non_exhaustive]`, thiserror): match on
variants, never on message text. Key variants:

- `HarnessNotFound { searched }`: discovery found no binary.
- `HandshakeFailed`: the binary would not start, or the stdio handshake
  failed. It carries `stderr`, and the I/O or decode error that failed it,
  when one did, as its source.
- `InitFailed`: any failure of `spawn()` after the handshake (the
  WebSocket connect, the initialization, the session-start hook), a
  harness that dies then included. It carries `stderr`, and the error that
  caused it, when one did (the `WebSocket` error of a connect that never
  succeeded, say), as its source.
- `ConnectionClosed`: the session is over. Every turn pending when the
  harness closes the connection fails with it and the tail of its `stderr`.
  So does every turn pending behind, or started after, one whose failure
  ended the session (below), without its message being sent;
  `agent.is_alive()` is false by then. A trigger's `TriggerContext::send`
  gets it too.
- `HarnessExited`: a failed exit on `shutdown()`, with `stderr`.
- `Config`: spawn-time validation: the safety gate, a policy for a tool that
  does not exist, and a setting that would do nothing without another.
- `Turn { kind, message }`: a failed turn (below).
- `Timeout { operation, timeout }`: a turn past its `with_turn_timeout`
  budget, or a message to the harness past its own bound; `operation`
  names what was still running (a custom tool, a hook, the send).
- `WebSocket`: a read or send on the connection that failed, with the
  transport error as its source.
- `Protocol`: a harness message this client could not parse, with the
  parse error as its source, a turn that ended without its final event, or
  a message this client could not encode.
- `Io`: a file `Media::from_file` could not read, named in its message, or
  harness discovery cut short by the runtime shutting down; the I/O error
  is its source.

An error's `Display` never repeats its source's text, so a reporter that
walks `source()` prints each cause once; one that prints only the top
error shows the step that failed, not the cause. No variant converts from
another error type with `?`: map your own I/O and JSON errors yourself.

A custom tool that fails is not an error of the turn: the model reads the
error and each cause below it, or what `on_tool_error` puts in their place,
and the turn goes on (see the custom tools section above). So does a call
to a tool the agent does not have.

A failed turn is `Turn { kind, message }`, where `kind` is a
`TurnFailure` (`#[non_exhaustive]`):

| `TurnFailure` | When | The agent after it |
|---|---|---|
| `ModelBackend { status }` | the model backend failed a call of the agent's own: with a status the harness does not retry (400, 401 or 403), or with one whose retries ran out (a 503, say). A subagent's failed call ends only the subagent | gone: respawn |
| `Trajectory` | the harness ended the turn with an error of its own, such as an MCP server that failed to load, or dropped the turn's message (see [Streaming](#streaming)) | gone: respawn |
| `Denied` | the pre-turn hook refused the turn (`message` is its reason) | usable |
| `Cancelled` | the harness cancelled the turn of its own accord | usable |

`kind.ends_session()` answers the last column. On harness 0.1.23 the
harness's run ends with a `ModelBackend` or `Trajectory` failure, and every
other turn, pending or later, fails with `ConnectionClosed`, naming the
failure, without its message being sent: the harness can take one more
message before it closes its WebSocket and answer it with an empty turn. The
failure of a turn the agent started itself counts too, read or not.

```rust,no_run
use genai_rs::antigravity::{AntigravityAgent, AntigravityError, TurnFailure};

# async fn run(agent: AntigravityAgent) -> Result<(), AntigravityError> {
match agent.chat("Summarize src/lib.rs").await {
    Ok(response) => println!("{}", response.text()),
    Err(AntigravityError::Turn { kind, message }) if kind.ends_session() => {
        eprintln!("the session is over ({kind}): {message}; spawn a new agent");
    }
    Err(AntigravityError::Turn { kind: TurnFailure::Denied, message }) => {
        eprintln!("refused: {message}");
    }
    Err(e) => return Err(e),
}
# Ok(())
# }
```

(A model error the harness retries, or one that did not stop the turn,
arrives as an `AgentEvent::Error` instead; see
[error severity](#event-decisions-trajectory-identity-and-error-severity).)

## Current limitations (follow-ups)

The [parity table](ANTIGRAVITY_BRIDGE_DESIGN.md#python-sdk-parity-google-antigravity-0124)
lists every Python SDK option this crate does not model, with the reason.
The ones a user is likeliest to look for:

- **User questions**: the `ask_question` builtin is answered "unanswered"
  automatically (never deadlocks) unless an `on_questions` hook is set —
  see [Answering agent questions](#answering-agent-questions).
- **Hooks are synchronous closures**, one per kind: each call runs on a
  thread of its own, bounded by the turn deadline; async work blocks on
  the runtime there.
- **A blocking tool body can't be preempted**: a cancel or the turn deadline
  abandons it, and it runs to its end on its own thread (see
  [Cancelling](#cancelling)).
- **A halt is session-wide**: stopping one turn also stops the agent's
  timers and background commands.
- **A subagent stopped while it waits is not reported**: when the model stops
  a subagent that is itself waiting on a command or on a subagent of its own,
  harness 0.1.24 does not say so. If another turn's subagent is at work then,
  the turn that delegated ends only when that one does, or at its timeout.
- **Only the bespoke `localharness` protocol**: 0.1.24 removed the
  harness's Interactions-mode transport, which never ran a turn (see the
  #494 decision in `docs/ANTIGRAVITY_BRIDGE_DESIGN.md`).
- **On Windows a forced kill ends the harness only**: the `run_command`
  commands it started outlive a dropped agent there; call `shutdown()`
  (see [Quick start](#quick-start)).
- **Not modeled (product decisions)**: Vertex AI endpoints (wire types
  exist; the supported path is a Gemini API key), the OpenAI-compatible and
  LiteRT model backends, and the beta `run_workflow` builtin (written
  disabled), whose workflows are Python scripts.
