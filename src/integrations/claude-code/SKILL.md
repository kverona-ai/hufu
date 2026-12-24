---
name: hufu
description: Hand work to other coding agents (Codex, Antigravity, Grok Build, Kimi Code, pi, Claude Code, any ACP agent) through Hufu, and follow, correct, check and collect it. Use when the user names Hufu or another agent to do something ("have Codex review this", "ask Grok too", "让 Codex 去做", "派给 Antigravity", "用虎符"), says dispatch, delegate or hand off, wants a second opinion from another model, wants independent tasks done side by side or in the background, asks about a Hufu job or mission, or wants to know what is left of an agent account's usage limits. Also for setting up Hufu's profiles, pools and roles. Not for the host's own built-in subagents, unless the user asks for Hufu.
---

# Hufu: dispatch work to other agents

Hufu runs other agents as background **jobs** and gives you back structured results. You stay the
commander: you decide what to hand off, to whom, and whether what comes back is good enough.

Use the `hufu_*` MCP tools. Without them, the `hufu` command line does the same (see the end). With
neither, Hufu is not installed here: say so and offer the
[install guide](https://raw.githubusercontent.com/kverona-ai/hufu/main/doc/guide/agent-install.md).

## Which tool

| The user wants | Call |
|---|---|
| Something done by another agent | `hufu_agents`, `hufu_submit`, `hufu_wait`, `hufu_result` |
| To correct or add to work already handed off | `hufu_send` on that job. Never a second job |
| To be asked before a job goes beyond its tier | `hufu_submit` with `approvals: ask`, then `hufu_approve` |
| A follow-up on finished work | `hufu_send`; `hufu_resume` with `fork: true` to try several ways from one point |
| To know how it is going | `hufu_status`, `hufu_logs` |
| To stop it | `hufu_cancel` |
| To know which models there are, or what is left of an account | `hufu_models`, `hufu_usage` |
| A whole goal carried out, planned and reviewed | `hufu_mission_start` (see Missions) |
| Hufu set up, changed or cleaned up | `hufu_doctor`, `hufu_profile_set`, `hufu_pool_set`, `hufu_config_set`, `hufu_prune` |

Hand off work that can be described completely, takes more than a few minutes, or gains from another
model's eyes. Do it yourself when it is a quick edit, or when explaining it would take longer than
doing it, unless the user asked for another agent.

## 1. Choose who does it

`hufu_agents` lists the profiles and pools: description, model, tiers, effort levels, capabilities.
Hufu does not spread work by itself, so every job names one of them.

- The user named an agent: use that one. If it cannot do the task, say so; do not swap it silently.
- Otherwise take the profile whose description and capabilities fit. For a second opinion, take a
  different vendor than the one that did the work.
- A **pool** is a set of stand-ins, usually several accounts of one agent. Name the pool; Hufu picks
  the member and moves on when one is not logged in or is rate limited.
- Before you hand out a lot of work, look at `hufu_usage`.

## 2. Submit

```jsonc
// hufu_submit
{
  "agent": "codex",
  "cwd": "/work/app",                    // give it: the default is where the MCP server was started
  "prompt": "...",
  "permission": "workspace-write",
  "isolation": "worktree",
  "acceptance": [ { "command": "npm test -- auth" }, { "paths": { "allow": ["src/auth/**", "test/auth/**"] } } ]
}
```

**The prompt.** The executor sees this text and the workspace, nothing of your conversation. Write:

1. the goal, and why, in a sentence or two;
2. where to look: files, symbols, the error message, what you already found or ruled out;
3. what must not change;
4. how to tell that it is done, with the command that proves it;
5. what to report: for a review, file and line of each finding; for a change, what was done and what
   was left open.

**The permission tier.** Ask for the lowest that works.

| Tier | For |
|---|---|
| `read-only` (default) | Reviews, analysis, questions. Most agents may run only a few commands that read, so do not ask for a build or a test run |
| `workspace-write` | Changes inside `cwd`, builds and tests |
| `full-access` | Only when the user asked for it for this task |

A profile that lacks the tier refuses the task. Pick another profile, or ask the user; never raise
the tier on your own.

**A write task** should also have:

- `acceptance`: commands that must exit 0, path rules. Without it the verdict is only `unchecked`.
- `isolation: worktree` when anything else, you included, writes to the same repository at the same
  time. The job gets its own checkout on branch `hufu/<job>`. That checkout starts at the last
  **commit**: uncommitted changes and ignored files (`node_modules`, `.env`) are not in it, so commit
  first, or have the task install what it needs.

**Optional**, when the user or the task calls for it:

| Argument | Use |
|---|---|
| `model`, `effort` | For this job only. Effort is `low`, `medium`, `high`, `xhigh`, `max` (`off` where the agent has it). A level the profile lacks is an error. `hufu_models` lists real model ids; do not guess one |
| `images` | Paths of a screenshot or a design the executor should see |
| `add_dirs` | Another directory it needs, such as a sibling repository |
| `approvals: ask` | It asks before an action its tier does not cover. Only when you or the user will answer |
| `own_mcp: false` | Without the MCP servers of the executor's own configuration |
| `output_schema` | The answer as JSON that matches a schema |
| `timeout` | Default 30m |
| `dry_run: true` | Shows the exact command and starts nothing |

`images`, `add_dirs`, `approvals` and `own_mcp` need a profile that has the capability (`images`,
`extra_dirs`, `asks`, `own_mcp_off` in `hufu_agents`). The task is refused otherwise.

Tell the user in one line what you handed to whom, with the job id.

## 3. Follow

Call `hufu_wait` with `job`, or `jobs: [...]` for several, and go on with other work.

- It returns when the **first** job has ended, with the end of that job's final message. Deal with
  that one, then wait for the ids in `pending`.
- In Claude Code's main conversation the call goes to the background, and the outcome arrives as a
  task notification. Do not poll.
- In other hosts it answers after `timeout_s` (50 s by default) at the latest. `wait_timed_out: true`
  means still running, not failed: call it again.
- To watch a job live, run `hufu logs <job> -f` with the Monitor tool.
  `| grep --line-buffered -E 'state|answer|denied|error|warning'` keeps only the news.

**The job asks** (`approvals: ask`): the wait returns with the question in `ask`: the tool, the whole
command or path, and why. Answer with `hufu_approve`: `allow: true`, or `false` with a `reason` that
says what to do instead. Allow only what the user's request covers; when in doubt, ask the user.
Unanswered, it is refused after 10 minutes. Then wait again.

**The user corrects or adds something**: `hufu_send` to the running job.

| `mode` | Use |
|---|---|
| `steer` (default) | An addition or a correction. It arrives when the current tool calls finish |
| `interrupt` | It is doing the wrong thing. It stops now, like Esc, and keeps its session and files |
| `queue` | Something to do after what it is doing |

Put everything into one message; some agents are restarted for each. A message cannot change the
agent, model, tier or directory: for those, cancel and submit again. A job that had already ended
answers with `continued_as`: follow that id from now on.

## 4. Collect and judge

The message in a wait answer is only its end. Read `hufu_result` before you judge, in this order:

1. `state`: did the run finish? `succeeded`, `failed`, `cancelled`, `timed_out`, `lost`.
2. `verdict`: did it pass its checks? `accepted`, `rejected`, or `unchecked` when there were none. A
   job can succeed and still be rejected; `tally` says which check failed.
3. `denied_actions`, `tool_failures`, `warnings`: what it could not do. With entries here the work is
   often incomplete, whatever the message claims.
4. `changes`: the files it changed, and the branch and worktree.
5. `final_message`. `full: true` gives a long one whole.

Then check the work itself: read the diff, and check a review's findings against the code before you
pass them on. What an executor says is a claim, not a fact.

**Bring worktree work back.** Everything the job changed is committed on `changes.branch`. Look at
`git diff <changes.base>...<branch>`, then merge it if the user asked for the change to land;
otherwise tell them the branch.

**Not good enough?** `hufu_send` to the finished job says what to change. It goes on in the same
session, workspace and checks.

**When it failed**, `reason` says why:

| `reason` | What to do |
|---|---|
| `auth_required` | The user logs in; `hufu_doctor` names the command. Never do it for them |
| `agent_unavailable` | Not installed. Another profile, or tell the user |
| `rate_limited` | `hufu_usage` shows when it resets. Another profile or a pool |
| `permission_denied` | Each entry of `denied_actions` may say in `allow` what would let it through. Resubmit with that if the user's request covers it |
| `tier_violated` | A read-only job changed files. Look at `changes`, then tell the user |
| `invalid_output` | The answer did not match `output_schema`. Send it back with what is wrong |
| `timeout`, `inactivity_timeout` | `hufu_send` to continue, or submit again with a longer `timeout` or a smaller task |
| `runner_died` (state `lost`) | `hufu_send` to continue |
| anything else | `detail`, then `hufu_logs` |

Do not resubmit the same task unchanged. After two failed tries, tell the user what is in the way.

**Report** who did it (the `agent` block has the profile, model and effort that really ran), what
changed, what was checked and what was not.

## Several jobs at once

Submit each independent task, then follow all of them with one `hufu_wait`. Two writers in one
directory overwrite each other, so give parallel write tasks `isolation: worktree`. When one needs the
other's success first, use `depends_on: ["<job>"]`. Jobs over the limit wait as `queued`; that is normal.

For a second opinion, give two agents the same read-only prompt, without telling either what the
other said, and compare.

## Missions

`hufu_mission_start` runs a goal in a managed loop: an advisor plans, executors work, the advisor
reviews, within budgets. The advisor, not you, assigns the tasks to the `executors` you list (default:
`roles.executors`). Use it when the user wants a goal carried out unattended. Follow it with
`hufu_mission_wait`, and read the report in `hufu_mission_status`.

With `"advisor": "caller"` (or `roles.advisor: caller`) you are the advisor. Pass `plan` with the
start, or answer the planning question in `needs` with `hufu_mission_answer`. When `hufu_mission_wait`
returns with a review in `needs`, read that job with `hufu_result` and answer `accept`, `revise` with
a `follow_up`, or `abort`.

## Setting Hufu up

- `hufu_doctor` shows what is installed, what is logged in and what to do next.
- A model and effort the user wants every time belong in a profile: `hufu_profile_set` with `model`,
  `effort` and a `description` that says what it is for. `defaults.effort` is for everything else.
- A second account of an agent is a second profile with its own `home`; `hufu_pool_set` makes a pool
  of both. The user logs in to each.
- `hufu_config_set` changes `roles.advisor`, `roles.executors`, limits and defaults.
- `hufu_prune` frees disk space. Call it with `dry_run` first and tell the user what would go.
  Branches stay.

Every change is checked before it is written. Configuration holds the names of environment variables,
never a key.

## Never

- `full-access`, or desktop control (`computer_use_apps`), unless the user asked for it for this task.
- Log an agent in, or read or print its credentials.
- Pass on "done" from an executor as your own finding without checking.

## The same on the command line

```
hufu agents            hufu models codex          hufu usage
hufu run -a codex -C /work/app -p workspace-write --isolation worktree --accept "npm test" "Refactor the token refresh"
hufu run -a codex -m <model> -e high --image shot.png "Why does the header overlap?"
hufu status            hufu wait --any <job>...   hufu result <job>        hufu logs <job> -f
hufu send <job> "Leave the public API alone"      hufu send --interrupt <job> "Stop, wrong file"
hufu approve <job>     hufu approve <job> --deny --reason "..."
hufu resume <job> --fork "Try it with a cache"    hufu cancel <job>
```

`hufu --json <command>` prints JSON. `hufu wait` exits with 0 when the job succeeded and no check failed, 3 failed,
5 timed out, 8 rejected by a check, 9 when it waits for your answer, 10 when the agent is not
installed or not logged in.
