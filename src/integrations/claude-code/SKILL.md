---
name: hufu
description: Delegate work to other coding agents (Codex, Antigravity, Grok Build, Kimi, pi, another Claude Code account) through Hufu. Use when a task can run in the background, when a second opinion from a different model helps, when several independent tasks can run side by side, or when the user asks to "dispatch", "delegate" or "hand off" work.
---

# Hufu: dispatch work to other agents

Hufu runs other agents as background **jobs** and gives you back compact, structured results.
You stay the commander: you decide what to hand off and you check what comes back.

Use the `hufu_*` MCP tools when they are available. The `hufu` command line does the same.

## The loop

1. `hufu_agents` – see which profiles and pools exist, what each can do, and which roles are set.
2. `hufu_submit` – hand off one task. Returns a job id at once. Give:
   - `prompt`: self-contained. The executor sees only this prompt and the workspace.
   - `agent`: a profile or pool name from step 1.
   - `permission`: `read-only` (default), `workspace-write`, or `full-access`. Ask for the lowest that works.
   - optional `model` and `effort`, when the user names them or the task calls for it. They apply
     to this job only and override the profile. Effort is `low`, `medium`, `high`, `xhigh`, `max`
     (`off` where the agent has it); step 1 shows the levels each profile has, and a level it lacks
     is an error. A model id is passed to the agent as it is; `hufu_models` with the profile name
     lists the ids and levels the agent itself offers, when you need to pick one.
   - optional `images`: paths of image files the executor should see, such as a screenshot.
   - optional `approvals: ask`, when you or the user will answer questions while the job runs (step 3).
   - optional `own_mcp: false`: without the MCP servers of the executor's own configuration.
   - optional `cwd`, `isolation: worktree` (own copy of the repository on its own branch),
     `acceptance` (commands that must exit 0, path rules), `output_schema`, and `dry_run: true`
     to see the command line without starting anything.
3. Keep working, and follow the job with `hufu_wait` (`job`, or `jobs: [...]` for several):
   - It returns as soon as one of the jobs has ended, with the end of that job's final message.
     Wait next for the ids in `pending`.
   - In Claude Code's main conversation the call moves to the background at once, and its outcome
     arrives as a task notification when a job ends. Go on with other work; do not poll in a loop.
   - Where it is answered in place instead (`claude -p`, an older Claude Code, a subagent in some
     sessions, another host), the answer comes after `timeout_s` (50 s by default) at the latest,
     with `wait_timed_out: true` if nothing ended: call it again.
   - `hufu_status` looks without waiting. To watch a job live, run `hufu logs <job> -f` with the
     Monitor tool: each event line reaches you as it happens, and the command ends with the job.
     `| grep --line-buffered -E 'state|answer|denied|error|warning'` keeps only the news.

   A job with `approvals: ask` can stop at an action its tier does not cover. `hufu_wait` then returns
   with the question in `ask`: the tool, the whole command or path, and why. Answer with `hufu_approve`
   (`allow`, and a `reason` for a refusal), then wait again. Allow only what the user's request
   covers; when in doubt, ask the user. Unanswered, it is refused after 10 minutes.

   If the user corrects or adds to the task while it runs, do not submit a new job: `hufu_send`
   gives the message to the running job, in the same session and workspace. The default (`steer`)
   reaches the agent when its current tool calls finish; `"mode": "interrupt"` stops it first,
   like Esc; `"mode": "queue"` waits for its turn to end. Sent to a job that has already ended, it
   continues the job in a new one (`continued_as`).
4. `hufu_result` – the whole outcome: the final message, changed files, skipped actions, tally
   outcomes, usage. The `final_message` in a wait answer is only the end of the job's final
   message; read `hufu_result` before you judge. A long final message keeps its start and its end
   there; `full: true` gives all of it.
5. Judge the result yourself. If it needs changes, `hufu_send` (or `hufu_resume`) sends a follow-up
   to the same session. `hufu_resume` with `fork: true` works in a copy of the session, to try more
   than one way from the same point.

## Who gets a task

You choose. Hufu does not spread work over the executors by itself: every job names one profile or
one pool.

- Pick the profile whose description, model and capabilities fit the task. If the user named an
  agent, use that one.
- A **pool** is a set of interchangeable profiles, usually several accounts of one agent. Name the
  pool and Hufu picks the member, and moves on to the next one when a member is not logged in or
  is rate limited. `hufu_usage` shows how much of each account's limits is left; look before you
  hand out a lot of work. A pool tries a used-up account last by itself.
- Independent tasks can go to different executors at the same time: submit each one, then follow
  them with one `hufu_wait` (`jobs: [...]`). It returns when the first one ends; deal with that
  one, then wait for the rest (`pending`).
- The result's `agent` block says which profile, model and effort really ran.

## Rules

- Never ask for `full-access` unless the user said so for this task.
- A job can **succeed and still be rejected**: `state` is about the run, `verdict` is about the
  acceptance checks. Read both.
- `denied_actions` lists what the executor wanted to do but was not allowed to. A result with
  denied actions is usually incomplete: report it or resubmit with a higher tier if the user agrees.
- Two writers in one directory overwrite each other. For parallel write tasks use `isolation: worktree`.
- `wait_timed_out: true` means "still running", not failure.
- Desktop control (computer use) needs an explicit grant listing the applications. Never add one on your own.

## Larger pieces of work

`hufu_mission_start` runs a managed loop: an advisor profile plans, executors work, the advisor
reviews, within budgets. There the advisor, not you, assigns each task to one of the `executors`
you list (default: `roles.executors`). Use it when the user wants a goal carried out unattended.
Follow it with `hufu_mission_wait` (in Claude Code a background task, like `hufu_wait`) and read
the report in `hufu_mission_status` when it ends.

With `"advisor": "caller"` (or `roles.advisor: caller`) you are the advisor: Hufu runs the tasks
in order, the checks, the rounds and the budgets, and asks you for the plan and the reviews. Pass
`plan` with the start, or answer the planning question in `needs` with `hufu_mission_answer`. When
`hufu_mission_wait` returns with a review in `needs`, read the job with `hufu_result` and answer
with `hufu_mission_answer`: `accept`, `revise` with a `follow_up`, or `abort`.

## Setting Hufu up for the user

`hufu_doctor` shows what is installed and logged in. `hufu_profile_set`, `hufu_pool_set` and
`hufu_config_set` change the configuration; every change is validated before it is written.
Several accounts of one agent are separate profiles with their own `home` directory; put them in a
pool to get failover between accounts.
`hufu_prune` frees disk space that finished work left: worktrees nobody has used for a while and
old job records. Branches stay. Call it with `dry_run` first and tell the user what would go and
how much space it frees; old worktrees are also removed on their own after 30 days.
A model and effort the user wants every time belong in a profile (`hufu_profile_set` with `model`,
`effort` and a `description` that says what the profile is for); `defaults.effort` sets the effort
for everything that names none.

## Command line equivalents

```
hufu run -a codex -p workspace-write --isolation worktree "Refactor the token refresh logic"
hufu run -a codex -m <model> -e high "Review src/auth for race conditions"
hufu status            hufu wait --any <job>...   hufu result <job>
hufu logs <job> -f     hufu cancel <job>          hufu resume <job> "Also update the docs"
hufu send <job> "Leave the public API alone"     hufu send --interrupt <job> "Stop, wrong file"
hufu usage             hufu approve <job>         hufu approve <job> --deny --reason "..."
```
