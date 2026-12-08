# ADR-0015: A running job takes messages, delivered the way each agent can take them

| | |
|---|---|
| **Status** | Accepted |
| **Date** | 2026-12-08 |

## Context

A job ran one prompt. When the caller found that the prompt was wrong or incomplete, the job was
already running, and the only ways forward were to cancel it, or to wait and send a follow-up with
`hufu resume`, which is a new job. The project owner commands from Claude Desktop through Hufu's
MCP tools and wanted what Claude Code gives a person at the keyboard: type while the agent works
and it takes the message when its current tool calls finish, or press Esc, then type, and it
changes course, in the same session, with nothing lost. They asked that Hufu keep that experience
the same for every executor and adapt the delivery to each agent itself.

The agents differ widely in what they accept while they work (the evidence is in the
[agent landscape](../research/agent-landscape.md#310-messages-while-an-agent-works)):

- Claude Code with streamed input (`--input-format stream-json`) takes user messages at any time
  and reads them when its current tool calls finish; an `interrupt` control request ends the turn
  and keeps the session.
- pi in RPC mode has `steer`, `follow_up` and `abort` commands, and a `prompt` that steers or
  follows up (`streamingBehavior`).
- Codex's app server has `turn/steer` and `turn/interrupt`; `codex exec` takes nothing while it
  runs.
- ACP v1 has no input during a prompt, only `session/cancel`; a session can be prompted again.
- Antigravity, Grok Build, Cursor and Kimi Code in their headless modes run one prompt per
  process. All but Kimi Code's print mode can resume the session they were stopped in.

## Decision

A job is a conversation, not a single prompt.

- **One job, many turns.** `hufu send` and `hufu_send` put a message in the job's inbox
  (`jobs/<id>/inbox/`). The runner delivers it, the job stays `running` between turns in the same
  profile, session and workspace, and it ends with one result and one tally check. A message never
  changes the agent, model, effort, tier, workspace, checks or output schema.
- **Three modes, as in Claude Code.** `steer` (the default) reaches the agent when its current
  tool calls finish, within the turn, or starts the next turn if the turn ends first. `interrupt`
  stops the agent now, like Esc, and then delivers. `queue` waits for the end of the turn.
- **Delivery is the adapter's business.** An adapter that can hand a message to the running agent
  declares `live_input` and gets a mailbox in its run request: Claude Code (streamed input), pi
  (RPC mode), Codex through a new `codex-app` adapter for its app server, and ACP (cancel, then
  prompt the session again, in the same process). For the others the runner emulates the same
  behaviour: it stops the agent at a tool-call boundary (at once for an interrupt), with a new,
  weakest cancel reason `redirect`, the way Ctrl-C does (SIGINT), and resumes the session with the
  message. An agent that cannot
  resume a stopped session (`resume_after_stop: false`) gets a steer message as its next turn and
  restarts with the task and every message on an interrupt. A profile can turn live input off with
  `live_input: false`.
- **The job's lifecycle stays closed.**
  - A job never waits for messages: a turn that ends with an empty inbox ends the job.
  - The inbox is closed with a marker, then read once more; a sender posts, checks the marker and
    withdraws its message if the inbox closed. Taking a message is an atomic rename and withdrawing
    it a delete, so exactly one side wins: a message is delivered, or the sender continues the job
    in a new one, never accepted and dropped.
  - `redirect` never replaces a user cancel or a timeout, and the previous agent process tree has
    exited before the next turn starts.
  - The time limit spans all turns, the inactivity limit applies per turn, and a job takes at most
    50 messages of 64 KiB.
  - A message that could not be delivered when the job ended is reported as `undelivered`.
  - A lost runner closes the inbox; a job the daemon requeues reopens it and folds every message
    into its prompt.
- **Ended jobs continue.** A message to an ended job creates a continuation job (`continues`) that
  waits for the first to be fully finished, resumes its session in its workspace, and brings back
  a worktree that was cleaned up from the job's branch.
- **Every file has a lifetime.** Because jobs now live longer and continue each other, every file
  Hufu writes was given a stated lifetime ([storage](../technical/storage.md)), and the gaps
  found on the way were closed: work nobody can finish ends as `abandoned`, branches with no
  commit of their own go with their worktree, logs are capped, and leftovers are swept.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Keep one prompt per job and tell callers to use `hufu resume` | The current behaviour; every correction is a new job that waits for the old one, and an interrupt is impossible |
| Keep the job alive and idle, waiting for the next message | A job that waits for input can wait forever; with the inbox handshake a later message continues the job instead, at no cost while nobody writes |
| Only the agents with native mid-run input | Leaves the most used executors (`codex exec`, Antigravity, Grok Build) without it; stopping at a tool-call boundary and resuming gives the same experience there |
| Codex's app server for every Codex job | A different protocol with its own approval flow; a separate `codex-app` profile lets it prove itself without changing the `codex` profile that is in use |
| Messages that may change the model or the tier | Would make a job's record ambiguous and could widen permissions mid-run; a new job is the clear way to change them |

## Consequences

- New MCP tool `hufu_send` (27 tools) and command `hufu send`; events `requester.message` and
  `turn`; `turns` in the result; `continues` in the job spec.
- The adapter contract gains `live_input`, `resume_after_stop` and the mailbox in the run request;
  Claude Code and pi are now run in their streamed and RPC modes, and a new adapter `codex-app`
  with a preset of the same name drives Codex's app server.
- `hufu prune` also ends abandoned work, deletes branches without work, and sweeps leftovers; the
  daemon rotates its log and runners cap the raw output they keep.
