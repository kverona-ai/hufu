## Delegating with Hufu

This machine has Hufu installed. To hand work to another agent, use the `hufu_*` MCP tools (or the
`hufu` command line): `hufu_agents` to see who is available, `hufu_submit` to start a background
job, `hufu_wait` to hear when it ends (one call follows several jobs and returns with the first
that ends; Claude Code runs it in the background) or `hufu_status` to look, `hufu_result` to read
the whole outcome. To correct or add to a running job, `hufu_send` to it instead of starting another.
Ask for the lowest permission tier that works, give every write task an acceptance check, and read
both `state` and `verdict` before trusting a result.
