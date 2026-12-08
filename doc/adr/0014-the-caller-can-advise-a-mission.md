# ADR-0014: The caller can advise a mission

| | |
|---|---|
| **Status** | Accepted |
| **Date** | 2026-12-08 |

## Context

[ADR-0004](0004-roles-are-configuration.md) gave the advisor role two forms. An **external
advisor** is the host agent in the user's own session: it calls Hufu job by job and holds the loop
itself. A **managed advisor** is a profile that Hufu starts: the mission engine holds the loop,
asks the profile for a plan and for reviews, and enforces order, checks, rounds and budgets.

The project owner commands from Claude Desktop, which dispatches through Hufu's MCP tools and
reviews the results itself. Claude Desktop could not be named as the advisor: `roles.advisor` had
to be a profile, and a profile is an agent that Hufu can start. Hufu cannot start Claude Desktop,
so the advisor in the configuration was an unrelated command-line agent that this way of working
never used, and the mission engine was out of reach for the agent that was actually in command.

## Decision

`roles.advisor`, and the `advisor` of a mission, may be **`caller`**: whoever started the mission,
through the MCP tools or on the command line. For such a mission Hufu starts no advisor job.

- **Plan.** The caller gives the plan with the start (`plan` on `hufu_mission_start`, `--plan`,
  `plan:` in a mission file) or answers the planning question later
  (`hufu_mission_answer`, `hufu mission answer --plan`). The question carries the same brief a
  managed advisor gets: the goal, the roster and the rules. A plan is validated by the same rules as
  an advisor's, at once, and refused with every problem if it cannot run.
- **Review.** Where a managed advisor would be asked to review, the task waits for the caller's
  verdict: `accept`, `revise` with a follow-up, or `abort`. The verdict is applied exactly as an
  advisor's, so failed acceptance checks still outrank `accept`.
- **Waiting.** The open questions are listed under `needs` in the mission's status.
  `hufu_mission_wait` and `hufu mission wait` return as soon as the mission waits for the caller,
  the latter with exit code 9. The driver keeps running and polls for the answers; time spent
  waiting counts toward `max_wall_clock`, so a mission nobody answers ends at its budget.
- **Names.** `caller` is reserved: no profile or pool may be called that, and it cannot be an
  executor, because Hufu cannot hand work to the agent that calls it.

A plan given up front is accepted for any advisor; with a profile as advisor, that profile then
only reviews.

## Alternatives considered

| Alternative | Why not |
|---|---|
| Leave it: the host is an external advisor and uses `hufu_submit` | Works, but the host gives up what the mission engine adds: dependency order, parallel tasks within limits, rounds on the same session, budgets, the ledger and the report |
| A separate value `none` for "no advisor" | Covered by `caller` with the plan given up front and `review: never`; a second value would add a mode without adding behaviour |
| Answers as MCP sampling or elicitation requests from Hufu to the host | Depends on host support that is uneven, and does not work from the command line; plain tool calls work with every host |
| Let the driver exit while it waits and start it again on each answer | No idle process, but two code paths for one state and a race between an answer and a starting driver; the existing pause and resume already cover restarts |

## Consequences

- Two MCP tools are added, `hufu_mission_wait` and `hufu_mission_answer` (26 tools), and one
  command, `hufu mission answer`, with exit code 9 for `hufu mission wait`.
- A configuration with a profile or pool named `caller` is now invalid.
- The mission ledger and report record that `caller` planned and reviewed, with each verdict.
