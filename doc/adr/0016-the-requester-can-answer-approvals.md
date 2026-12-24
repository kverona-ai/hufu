# ADR-0016: The requester can answer an agent's approval requests, when the task says so

| | |
|---|---|
| **Status** | Accepted |
| **Date** | 2026-12-24 |

## Context

Hufu answers permission requests itself, from the task's tier, and refuses everything the tier does
not cover. That was decided on 2026-11-12 (question Q3 of the
[requirements](../requirements/requirements.md#11-questions-and-decisions)) because an unattended
job must never wait for an answer that may not come.

Most jobs are not unattended, though. They are started by an agent that waits for them with a person
next to it, and one refused command, such as installing a package, can cost the whole job. The ways
out were a higher tier for the whole job or a rule written in advance.

The comparison of the agents' features on 2026-12-24
([agent landscape, section 3.12](../research/agent-landscape.md#312-capabilities-compared)) showed
that several agents can hold such a request open: Claude Code sends it over its streamed connection
(`can_use_tool`), Codex's app server sends approval requests, and ACP is built around
`session/request_permission`. The project owner asked for the findings to be implemented for every
agent that can do it, as a capability of the adapter layer.

## Decision

- **Off by default.** `approvals: deny` stays the default, so the decision of 2026-11-12 holds for
  every job that does not say otherwise. `approvals: ask` is set per task or per profile.
- **One action, one answer.** A question carries the tool, the whole command or path and the
  reason. The answer, `hufu approve` or `hufu_approve`, lets that one action through or refuses it.
  There is no "always allow": a lasting permission belongs in `allow_execute` or in the tier.
- **No question can hang a job.** After `defaults.approval_timeout` (10 minutes) the action is
  refused and the agent goes on. A cancel, a timeout of the job and an interrupting message end the
  question too.
- **The question reaches whoever waits.** `hufu_wait`, `hufu wait` and `--wait` return with it, the
  command line with exit code `9`, as for a mission that waits for its caller.
- **The tier still means something.** Edits at `read-only` are never asked about, because a
  read-only job that changed files fails whoever allowed it. Leaving a planning mode is refused.
- **Missions and computer-use steps do not ask.** Nobody follows their single jobs. The runner's
  grants for computer use stay as [ADR-0008](0008-computer-use-is-a-routable-capability.md) has them.
- **Only agents that wait.** An adapter declares `asks`. A task with `approvals: ask` for any other
  profile is refused instead of running without questions.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Ask by default | Every job nobody watches would lose ten minutes at each refused action |
| Let the advisor of a mission answer | The advisor is a job itself and runs between tasks, not beside them; its plan already chooses the tier |
| Remember an answer for the rest of the job | A command prefix allowed once would cover commands nobody saw; `allow_execute` says this explicitly |
| Stop the agent at the refusal and resume it with more rights | Works for every agent, but costs a restart per question and widens the whole run instead of one action |

## Consequences

- New command `hufu approve`, new MCP tool `hufu_approve`, exit code `9` for jobs, the event decision
  `ask`, `ask` in a job's state and `asks/` in its directory.
- The adapter contract gains `asks` and the `Approver` of a run request.
- An agent connected to Hufu can approve actions of the jobs it started. It could already start a job
  at `full-access`, so this gives it nothing new; the tool's description tells it to allow only what
  the user's request covers.
