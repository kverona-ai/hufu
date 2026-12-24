<p align="center">
  <img src="doc/assets/hufu-banner.svg" alt="Hufu 虎符：任意 Agent 持符，任意 Agent 执行" width="100%">
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <a href="LICENSE"><img alt="许可证：Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-d9931f"></a>
  <a href="https://github.com/kverona-ai/hufu/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/kverona-ai/hufu/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/kverona-ai/hufu/releases/latest"><img alt="版本：1.5.1" src="https://img.shields.io/badge/release-1.5.1-2e7d32"></a>
  <a href="doc/deployment/deployment.md"><img alt="Linux、macOS、Windows" src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-4b6bfb"></a>
  <a href="doc/adr/0007-implement-in-rust.md"><img alt="使用 Rust 编写" src="https://img.shields.io/badge/built%20with-Rust-b7410e"></a>
  <a href="https://github.com/kverona-ai/hufu/issues"><img alt="欢迎提 issue" src="https://img.shields.io/badge/issues-welcome-8e44ad"></a>
</p>

# Hufu 虎符

**虎符（Hufu）是可插拔指挥者的多 Agent 调度层。** 任意编码 Agent 或模型都可以充当负责规划和验收的
advisor，正在和你对话的 Agent 也可以，哪怕虎符自己启动不了它，比如 Claude Desktop。任意其他 Agent
都可以被派去执行任务。无论两端是哪些 Agent，用的都是同一份任务规格、同一组命令和同一种结果格式。

虎符 1.5 可以驱动 Codex、Claude Code、Antigravity、Grok Build（Cursor 已于 2026 年
11 月 30 日并入）、Kimi Code、pi（以及通过 pi 接入的 OpenRouter、DeepSeek、Z.ai 等模型 API），以及任何
支持 Agent Client Protocol 的 Agent。它在 Linux、macOS、Windows 上都是一个自包含的程序，每个版本都
带有六个平台的预编译程序。维护者已经在自己的 Mac 上实际使用虎符，调度真实登录的 Agent。

[安装](#安装和启动) · [可以这样说](#可以这样说) · [支持的 Agent](#支持的-agent) ·
[虎符 skill](#虎符-skill) · [用户指南](doc/guide/user-guide.md) · [发布说明](doc/releases/v1.5.1.md)

## 为什么要做

现在多数开发者都同时装着好几个编码 Agent，它们各有所长，额度和价格也不一样。想让其中一个把活交给
另一个，目前只能靠一次性的胶水脚本，而这些胶水总是在同样的地方出问题：

- **每个 Agent 的驱动方式都不一样。** 参数、输出格式、退出码各不相同。
- **权限默认值差别极大。** 同样是无人值守运行，有的 Agent 默认只读，有的默认全部放行。同一段脚本
  换一个 Agent 就可能从安全变成危险。
- **长任务会跟着发起它的会话一起消失。**
- **指挥者是写死的。** 想换一个 Agent 来做规划，就得从头再来。

虎符用一个小型的本地调度器取代这些胶水：只有一个可执行文件，不需要常驻服务，除了你本来就在用的
Agent 之外不向任何地方发送数据。

## 安装和启动

### 让你的 Agent 来安装

这是安装虎符的首选方式。把下面这段话贴给你正在用的编码 Agent（Claude Code、Codex、Grok Build、
Kimi Code、Antigravity，或者其他任何能执行命令的 Agent）：

```text
请在这台机器上安装并配置 Hufu（虎符）。按这份指南操作：
https://raw.githubusercontent.com/kverona-ai/hufu/main/doc/guide/agent-install.md
完成后告诉我你改了什么，还有哪些事需要我自己做。
```

Agent 会检查本机环境，运行安装脚本和 `hufu up`，用 `hufu doctor` 核对结果，然后向你汇报。通常只剩两件事
需要你自己做：

- **登录**还没登录的 Agent。虎符不替你安装 Agent，也不替你登录，所以机器上至少要有一个已安装并已登录的
  Agent 命令行；
- **重启你的 Agent**，让它看到虎符的工具。

机器上装了几个 Agent，结果不一样：

| 已安装的 Agent | `hufu up` 的行为 |
|---|---|
| 一个都没有 | 不做任何改动就停下，列出每个受支持 Agent 的安装和登录命令，以退出码 10 结束。装好一个之后，再运行一次 `hufu up` 即可 |
| 只有一个 | 照常完成全部配置，并提示这个 Agent 同时担任 advisor 和唯一的 executor：规划、执行、复核都是它自己。再装一个 Agent，或者给同一个 Agent 加第二个账号，才能发挥虎符的用处 |
| 两个或更多 | 照常完成全部配置。找到的第一个 Agent 担任 advisor，全部 Agent 都是 executor |

之后配置虎符就是和任何一个已接入的 Agent 对话："把我的第二个 Codex 账号加进来，和现有的组成一个池"、
"让 Claude 当 advisor"，或者"你自己当 advisor"（`caller`，适合 Claude Desktop 这类虎符启动不了的
Agent）。API key 留在你自己的 shell 里，虎符只记录变量的名字。

Agent 照着做的那份指南是 [doc/guide/agent-install.md](doc/guide/agent-install.md)（英文）。如果只把这个
仓库的地址交给 Agent，它可以通过 [AGENTS.md](AGENTS.md) 和 [llms.txt](llms.txt) 找到这份指南。

### 也可以手动安装

```bash
# macOS 和 Linux
curl -fsSL https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.sh | sh -s -- --up
```

```powershell
# Windows（PowerShell）
$env:HUFU_UP = "1"; irm https://raw.githubusercontent.com/kverona-ai/hufu/main/src/install/install.ps1 | iex
```

安装脚本只往机器上放一个文件 `hufu`。带上 `--up` 后会接着执行 **`hufu up`**，一条命令完成全部配置：

1. 检测本机装了哪些 Agent，据此写出第一份配置；
2. 把虎符的 MCP 服务注册到这些 Agent 里，让它们都能通过虎符派活；
3. 启动可选的守护进程；
4. 做一遍检查，告诉你还缺什么（比如某个 Agent 还没登录）。

`hufu up` 全程不提问。只有确实有 Agent 能接活时，它才会显示 `ready`；一个 Agent 都没装时，它会停在第 1 步，
并告诉你该装什么。

想自己编译：`cargo install --git https://github.com/kverona-ai/hufu hufu-cli --locked`（需要 Rust 1.89
或更新版本）。更多安装方式见[部署文档](doc/deployment/deployment.md)。

### 保持更新

```console
$ hufu update            # 更新到最新版本
$ hufu update --check    # 只检查有没有新版本
```

`hufu update` 会下载最新版本，核对 SHA-256 校验和，确认新程序能在本机启动，然后才替换旧程序。如果
守护进程原本在运行，它会重启守护进程，最后运行一遍 `hufu doctor`。正在运行的作业继续用它们启动时的
版本跑完，配置和作业记录都不会被改动。更新后再运行一次 `hufu setup`，让[虎符 skill](#虎符-skill) 也跟上。`--version v1.0.0` 安装指定版本，想退回旧版本也用它。也可以
直接对你的 Agent 说"更新 Hufu"。更新之后，重启已接入虎符的 Agent，它们才会用上新版本。

## 可以这样说

你只要对平时用的 Agent 说话，由它来调用虎符。装好并重启 Agent 之后，可以试试这些：

| 你说 | 会发生什么 | 详见 |
|---|---|---|
| “让 Codex 检查 src/auth 有没有竞态问题。” | Codex 在后台只读运行，你的 Agent 读完结果后向你汇报 | [任务派给谁](#任务派给谁) |
| “这次用 gpt-6.2-sol，思考强度 high。” | 只对这一个作业指定模型和思考强度 | [模型和思考强度](#指定模型和思考强度) |
| “让 Codex 在 worktree 里修好 auth 测试，`npm test` 通过才算完成。” | 作业在自己的分支上工作，由虎符亲自运行检查 | [验收结果](#验收结果并合回来) |
| “问问 Codex 和 Antigravity 这次迁移安不安全，对比一下。” | 两个作业同时运行，最后给你一份对比 | [任务派给谁](#任务派给谁) |
| “告诉它不要动公开 API。” | 消息送到正在运行的作业，不用另开一个 | [作业运行中插话](#作业运行中插话) |
| “遇到没有权限做的事先问我。” | 作业停下来等你同意或拒绝 | [让作业先来问你](#让作业先来问你) |
| “把这张截图给 Codex，让它修好页头。” | 图片随任务一起交过去 | [图片](#带上图片从同一个会话试两种做法) |
| “我的几个 Codex 账号还剩多少额度？” | 列出每项额度用了多少、什么时候重置 | [剩余额度](#查看各账号的剩余额度) |
| “把 HTTP 客户端迁移到 async/await，Claude 规划和复核，Codex 和 Antigravity 干活。” | 一个 mission：规划、执行、检查、复核 | [mission](#mission由-advisor-分配) |
| “把我的第二个 Codex 账号加进来，和现有的组成一个池。” | 修改虎符的配置，写入之前先校验 | [账号池](#账号池可以互相替代的执行者) |

### 1.5 新增

- **[查看各账号的剩余额度](#查看各账号的剩余额度)**：`hufu_usage` 直接问 Codex、Antigravity 和 Grok Build
  2.x；额度用完的账号，账号池放到最后再试。
- **[作业可以先来问你](#让作业先来问你)**，再去做权限档位之外的事。
- **[任务可以带图片，同一个会话可以分头试两种做法](#带上图片从同一个会话试两种做法)。**
- **[虎符 skill](#虎符-skill)**（1.5.1）重写了一遍，教你的 Agent 用好虎符；`hufu setup` 现在也会给 Codex、Grok Build、
  Kimi Code 和 Antigravity 装上它。
- **出了问题说得更清楚**：工具调用失败会写明原因，排队的作业会说明在等什么。

其余改动，以及一处变了的默认行为，见 [1.5.0](doc/releases/v1.5.0.md) 和 [1.5.1](doc/releases/v1.5.1.md) 的发布说明。

## 工作方式

```mermaid
flowchart LR
    subgraph Callers["谁持符"]
        A1["任何支持 MCP 的 Agent<br/>Claude Code、Codex、Grok Build 等"]
        A2["任意 Agent 或模型<br/>作为托管 advisor"]
        A3["脚本和 CI"]
    end

    H["<b>虎符 Hufu</b><br/>校验 · 调度 · 记录 · 验收"]

    subgraph Executors["谁干活"]
        E1["Codex"]
        E2["Antigravity"]
        E3["Grok Build"]
        E4["Kimi Code"]
        E5["Claude Code"]
        E6["pi → OpenRouter、<br/>DeepSeek、Z.ai、Kimi"]
        E7["任何 ACP Agent"]
    end

    A1 --> H
    A2 --> H
    A3 --> H
    H --> E1
    H --> E2
    H --> E3
    H --> E4
    H --> E5
    H --> E6
    H --> E7
    H <--> S[("磁盘上的作业记录")]
```

1. 调用方提交一个**任务**：提示词、Agent 配置（profile）、权限档位、思考强度，以及可选的验收条件。
2. 虎符先按该 Agent 的真实能力做校验，再用**显式**参数启动它，运行它的进程不依赖调用方。
3. 所有过程都记录在磁盘上，之后任何会话都能查询状态、取回结果。
4. **合符检查**把结果和任务的验收条件对一遍，通过了工作才算完成。

## 核心设计

| | |
|---|---|
| 🐯 **可插拔的指挥者** | advisor 和执行者是配置里的角色，不是写死的代码。同一个 Agent 这次做规划，下次可以去执行。advisor 也可以设成 `caller`：由你正在对话的 Agent 自己规划和复核，虎符负责执行。见[自己当 advisor 的 mission](#自己当-advisor-的-mission) |
| 📜 **统一的任务规格** | 同一份 YAML 可以驱动 Codex、Antigravity、Grok Build、Kimi Code、Claude Code、pi 和任何 ACP Agent |
| 👥 **多个执行者，多个账号** | 可以配置任意多个 profile，包括同一个 Agent 的多个账号。账号池可以故障切换或轮流使用。见[任务派给谁](#任务派给谁) |
| 💬 **和运行中的作业对话** | 作业跑起来以后还能补充或纠正，就像在 Claude Code 工作时直接打字：消息并入当前这一轮，或者像按 Esc 那样打断它。不用另开作业，也不用把前因后果再讲一遍。见[作业运行中插话](#作业运行中插话) |
| 📊 **知道还剩多少额度** | 派活之前先看每个账号的额度还剩多少。额度用完的账号，账号池会放到最后再试，直到它重置。见[查看各账号的剩余额度](#查看各账号的剩余额度) |
| 🙋 **先问我再做** | Agent 要做权限档位之外的事时，作业可以停下来等你点头，而不是直接跳过。见[让作业先来问你](#让作业先来问你) |
| 💾 **作业不随会话消失** | 状态、日志和结果都在磁盘上。会话丢了，工作还在 |
| 🧹 **自己收拾磁盘** | 旧的 worktree、记录和日志会自动清理，有工作成果的分支保留。见[保持磁盘整洁](#保持磁盘整洁) |
| 🔒 **显式的权限** | 三个档位：`read-only`、`workspace-write`、`full-access`，按 Agent 逐一翻译。Agent 做不到的档位直接拒绝，绝不悄悄放宽；只读作业如果改了文件，直接判失败。见[作业能做什么](#作业能做什么) |
| 🎚️ **按任务指定模型和思考强度** | 模型和思考强度可以按任务、按 profile 指定，也可以设全局默认。思考强度用一套从 `low` 到 `xhigh`、`max` 的刻度映射到各 Agent 自己的控制方式；映射不了就报错，而不是悄悄忽略。可用的模型由虎符直接问各 Agent。见[怎样设置](#指定模型和思考强度) |
| ✅ **合符检查** | 退出码为 `0` 不等于成功。工作是否被接受由验收条件决定。见[验收结果](#验收结果并合回来) |
| 🔌 **MCP 接入，ACP 接出** | 任何支持 MCP 的 Agent 都能驱动虎符，甚至替你配置虎符。任何支持 ACP 的 Agent 写几行配置就能被驱动 |
| 🖥️ **可路由的 computer use** | 任务可以被授予操作桌面应用的权限。具体由谁来操作可以配置：单独的操作者 profile，或任何支持 computer use 的执行者。必须有显式授权 |
| 🦀 **单一可执行文件** | 使用 Rust 编写。Linux、macOS、Windows 上都只有一个自包含的 `hufu`，不需要安装运行时 |

## 命令行和配置文件

Agent 通过虎符能做的事，命令行也都能做。把任务交给另一个 Agent，自己继续干别的：

```console
$ hufu run --agent codex --permission workspace-write --isolation worktree \
    --accept "npm test" "重构 src/auth 下的 token 刷新逻辑，并保持测试通过"
j_7k2m9x4qpd

$ hufu status j_7k2m9x4qpd
$ hufu wait j_7k2m9x4qpd
$ hufu result j_7k2m9x4qpd
```

让任意模型来指挥一整个 mission：

```console
$ hufu mission start --advisor claude --executors codex,kimi-acp,agy \
    "把 HTTP 客户端从回调风格迁移到 async/await，保持测试通过"
```

Agent 只需要描述一次，写成 profile。同一个 Agent 的多个账号就是多个 profile：

```yaml
roles:
  advisor: claude                  # advisor 配一个：一个 profile，或者 `caller`（你自己规划和复核）
  executors: [codex-any, agy]      # 执行者可以有任意多个：profile 或账号池

profiles:
  codex:
    adapter: codex-cli
    effort: high
  codex-work:                      # 第二个 Codex 账号
    adapter: codex-cli
    account: work
    home: ~/.codex-work            # 这个账号自己的登录目录
  or-reasoner:                     # 通过 pi 接入 OpenRouter 上的任意模型
    adapter: pi
    provider: openrouter
    model: vendor/model-slug
    env: [OPENROUTER_API_KEY]      # 只写变量名，值留在你的 shell 里

pools:
  codex-any:
    members: [codex, codex-work]
    strategy: failover             # 也可以是 round-robin、least-busy

capabilities:
  computer_use:
    route: dedicated               # 或 executor：由作业自己的 Agent 操作桌面
    agent: claude                  # 任何声明了支持 computer use 的 profile
```

这些都可以不打开文件来完成（`hufu profile add`、`hufu pool add`、`hufu config set`），也可以直接
让任何已接入的 Agent 通过虎符的 MCP 工具替你配置。

更多示例见 [`doc/examples/`](doc/examples/)。全部命令和配置项见[用户指南](doc/guide/user-guide.md)。

## 支持的 Agent

| Agent | 适配器 | 虎符的驱动方式 | 支持的档位 | 模型列表来自 |
|---|---|---|---|---|
| Codex（OpenAI） | `codex-cli` | `codex exec --json` | 全部三档 | `codex debug models` |
| Codex，经由它的 app server | `codex-app` | `codex app-server`，也就是 Codex IDE 插件用的协议；消息直接并入正在进行的一轮 | 全部三档 | `codex debug models` |
| Claude Code（Anthropic） | `claude-cli` | `claude -p`，输入和输出都是流式 JSON | 全部三档 | 虎符抄录的 Claude Code 模型文档 |
| Antigravity（Google） | `agy-cli` | `agy -p --output-format stream-json` | 全部三档 | `agy models` |
| Grok Build（xAI，Cursor 已并入），统一版 2.x 和经典版 1.x 都支持 | `grok-cli` | `grok -p --output-format streaming-json`，`dontAsk` 模式加显式放行规则和 Grok 自己的沙箱 | 全部三档（Windows 上为 `read-only`、`full-access`） | `grok models` |
| Kimi Code（Moonshot） | `kimi-cli` | print 模式，可续接会话 | 仅 `full-access` | Kimi 的 `config.toml` |
| pi，以及通过它接入的 OpenRouter、DeepSeek、Z.ai、Kimi、Qwen、MiniMax 等 | `pi` | RPC 模式 | `read-only`、`full-access` | `pi --list-models` |
| Kimi Code、Antigravity、Grok Build、Gemini CLI、OpenCode、Goose、Qwen Code 等 ACP Agent | `acp` | Agent Client Protocol v1，每一次权限请求都由虎符回答 | 标记为已核实之前只有 `full-access`，之后全部三档 | 会话里的模型选项 |
| Cursor 旧版 CLI，机器上还装着时 | `cursor-cli` | `cursor-agent -p --output-format stream-json` | 全部三档 | `cursor-agent models` |
| 其他任何程序 | `external` | 你自己写的适配器程序，走一个很小的 JSON 协议 | 由它自己声明 | 无 |

每种都有现成的预设（`codex`、`codex-app`、`claude`、`agy`、`grok`、`kimi`、`pi`；走 ACP 的 `kimi-acp`、
`agy-acp`、`grok-acp`、`dsh`；给 Cursor 旧版 CLI 用的 `cursor`、`cursor-acp`），装好的 Agent 不用写配置就能用。
`hufu agents` 列出你自己的 profile 能做什么，`hufu agents --probe` 检查是否已安装、已登录，
`hufu models <profile>` 列出 Agent 自己提供的模型和思考强度档位。

`dsh` 是 DeepSeek Harness，目前是开发者预览版，默认会把会话日志上传到 deepseek.com，要在它自己的设置里关掉，
所以虎符不会自动选用它。

**Cursor 现在就是 Grok Build。** 两者已于 2026 年 11 月 30 日合并，要用的 Agent 是 `grok`。没有特殊设置的
`cursor` profile 照常可用：Cursor 的旧版 CLI 已经没了时，虎符改用 Grok 来跑，并在结果里说明。
[详细规则](doc/guide/user-guide.md#2-the-ideas-in-one-minute)。

**任务还能带什么，哪些 Agent 支持。** 任务要用的能力 Agent 没有时，虎符在开始之前就会拒绝。

| | Codex | Claude Code | Antigravity | Grok Build | Kimi Code | pi | ACP Agent |
|---|---|---|---|---|---|---|---|
| 附带图片（`images`） | ✅ | ✅ | 走 ACP | ✅ | 走 ACP | ✅ | 看 Agent 自己 |
| 在会话的副本里继续（`fork`） | ✅ | ✅ | 走 ACP | ✅ | 走 ACP | ✅ | 看 Agent 自己 |
| 被拒的操作先问你（`approvals: ask`） | 用 `codex-app` | ✅ | 走 ACP | 走 ACP | 走 ACP | | ✅ |
| 不加载 Agent 自己的 MCP 服务器（`own_mcp: false`） | ✅ | ✅ | | | | ✅ | |
| 剩余额度（`hufu usage`） | ✅ | 作业运行中 | ✅ | ✅（2.x） | | | |
| 工作区之外的更多目录（`add_dirs`） | ✅ | ✅ | ✅ | | ✅ | | 看 Agent 自己 |

**哪些在真实 Agent 上试过。** 1.4.0 之前，维护者在自己的 Mac 上用真实登录的 Agent 把每个适配器都验证过，此后的
改动以各 Agent 的文档和公开源码为准。1.4.0 的改动里，Codex 和 Antigravity 跑过真实任务；Claude Code 和
Grok Build 1.x 只试了参数和登录检查；Kimi Code、pi 和 Grok Build 2.x 只读了资料，没有实际运行。1.5.0 新增的部分里，
Codex（剩余额度、图片、会话分叉、拒绝审批）和 Antigravity（剩余额度）于 2026 年 12 月 24 日在真实 Agent 上试过，
其余用模拟的 Agent 测试。每个 Agent 的依据记录在[Agent 调研](doc/research/agent-landscape.md)里。

### 作业能做什么

| 档位 | Agent 可以 |
|---|---|
| `read-only`（默认） | 读取工作区；能接受这类规则的 Agent 还可以用几条只读命令（`ls`、`cat`、`grep`、`git status` 等）。改了文件的作业判失败 |
| `workspace-write` | 还可以修改工作区里的文件。Codex 和 Antigravity 可以在自己的沙箱里运行任何命令；其他 Agent 能运行什么，写在 profile 的 `allow_execute` 里（比如 `npm test`） |
| `full-access` | 做你的用户账号能做的任何事。必须明确提出才会给 |

- **绝不悄悄放宽。** 守不住某个档位的 Agent，会在开始之前就拒绝任务。
- **被拒的操作会列出来**，在 `denied_actions` 里，并写明下次怎样放行。停在这种操作上就结束这一轮的 Agent，
  虎符会让它跳过这一步继续做，最多三次。
- **你在 Agent 里自己保存的规则会叠加生效。** 你在 Agent 里放行过的操作，虎符运行它时也同样放行。`hufu doctor`
  会列出其中超出较低两档的规则。
- **每个作业都会列出它改了哪些文件**，装着多个仓库的目录也一样；几个作业同时改同一个目录时会提示。
- **MCP 工具失败会点名**，在 `tool_failures` 里写明报了什么错，你可以直接去修服务器，不用反复重派作业。

每个 Agent 具体怎样受档位约束，见用户指南：[Permissions](doc/guide/user-guide.md#5-permissions-and-effort)。

## 在任何 Agent 里使用

`hufu setup`（`hufu up` 会自动运行它）把虎符的 MCP 服务注册到 Claude Code、Codex、Grok Build、Kimi Code、
Antigravity 和 Cursor，并装好 [skill](#虎符-skill)；其他宿主用 `hufu setup --agent generic --print` 拿到配置片段。接入后的 Agent 会多出
29 个工具：

| 用途 | 工具 |
|---|---|
| 派活和跟踪 | `hufu_agents`、`hufu_models`、`hufu_usage`、`hufu_submit`、`hufu_status`、`hufu_wait`、`hufu_result`、`hufu_logs`、`hufu_send`、`hufu_approve`、`hufu_resume`、`hufu_cancel` |
| mission | `hufu_mission_start`、`hufu_mission_status`、`hufu_mission_wait`、`hufu_mission_answer`、`hufu_mission_pause`、`hufu_mission_resume`、`hufu_mission_abort` |
| 配置 | `hufu_config_get`、`hufu_config_set`、`hufu_profile_set`、`hufu_profile_remove`、`hufu_pool_set`、`hufu_pool_remove`、`hufu_init`、`hufu_setup` |
| 体检和磁盘 | `hufu_doctor`、`hufu_prune` |

### 虎符 skill

工具只说明 Agent 能调用什么，[skill](src/integrations/claude-code/SKILL.md) 教它怎样用好这些工具：什么时候派活、
派给谁，提示词里必须写清什么，该要哪个权限档位和哪些验收条件，怎样纠正运行中的作业，以及相信结果之前要看哪些内容。

`hufu setup` 会装好它：Claude Code 的放在 `~/.claude/skills`；Codex、Grok Build、Kimi Code 和 Antigravity 都会读取
`~/.agents/skills`，共用一份。之后新开的会话里，遇到合适的请求 Agent 会自己加载它，你也可以直接点名，比如
Claude Code 里的 `/hufu`、Codex 里的 `$hufu`。

**更新虎符之后，再运行一次 `hufu setup`**：`hufu update` 不会改动 skill。某一份不是当前版本时，`hufu doctor` 会提示。
其他宿主见用户指南：[The Hufu skill](doc/guide/user-guide.md#the-hufu-skill)。

## 指定模型和思考强度

每个执行者运行时都有一个模型和一档思考强度（effort）。两者都可以在三个地方设置，前面的优先：

| | 在哪里设置 | 作用范围 |
|---|---|---|
| 1 | **任务**：`hufu_submit` 的 `model` 和 `effort`（命令行是 `hufu run` 的 `-m` 和 `-e`，任务文件里是 `model:` 和 `effort:`） | 只对这一个作业 |
| 2 | **profile**：它的 `model` 和 `effort` | 这个 profile 的每一个作业 |
| 3 | 配置里的 **`defaults.effort`**（只有思考强度） | 其余所有情况 |

三处都没写时，用 Agent 自己默认的模型和思考强度。

### 在 Agent 里调用

这是最常用的方式。对任何已接入虎符的 Agent（Claude Code、Codex、Grok Build 等）直接说你想要什么，
它会替你发起工具调用。

**有哪些模型可选？**

> 虎符里的 Codex 能用哪些模型，各有哪些思考强度？

```jsonc
// hufu_models
{ "agent": "codex" }
```

虎符会直接问 Agent（这里是运行 `codex debug models`），所以列出的是你的账号实际能用的模型 id，每个都
带着它的思考强度档位和默认档位，另外还列出虎符对这个 profile 接受哪些 effort 值。

**只针对一个任务。**

> 让 Codex 检查 src/auth 里有没有竞态问题，用 gpt-6.2-sol，思考强度 high。

```jsonc
// hufu_submit
{
  "agent": "codex",
  "prompt": "检查 src/auth 里的竞态问题，逐条给出文件和行号。",
  "model": "gpt-6.2-sol",
  "effort": "high"
}
```

**针对某个执行者的所有任务。** 给这个组合起个名字，存成一个 profile。它的描述（description）
之后会被你的 Agent 或 mission 的 advisor 读到，用来决定任务派给谁：

> 在虎符里加一个 profile，叫 codex-deep：Codex 配 gpt-6.2-astra，思考强度 xhigh，用来做困难的
> 设计和排错工作。

```jsonc
// hufu_profile_set
{
  "name": "codex-deep",
  "profile": {
    "adapter": "codex-cli",
    "model": "gpt-6.2-astra",
    "effort": "xhigh",
    "description": "困难的设计和排错工作"
  }
}
```

**作为全局默认。**

> 把虎符的默认思考强度设成 medium。

```jsonc
// hufu_config_set
{ "key": "defaults.effort", "value": "medium" }
```

想在真正运行之前看看会传什么参数，可以让它先试运行（"先把命令给我看看"）：带上
`"dry_run": true` 的 `hufu_submit` 会返回完整的命令行，但不启动任何东西。作业结束后，
`hufu_result` 里的 `agent` 一栏会写明实际使用的 profile、模型和思考强度。

### 思考强度的刻度

所有 Agent 共用一套刻度：`off`、`low`、`medium`、`high`、`xhigh`、`max`。`default` 表示什么都不
传，交给 Agent 自己决定；`native:<值>` 表示把 Agent 自己的原生取值原样传过去，例如 Codex 的
`native:ultra`（交给子 Agent 并行处理）或 Claude Code 的 `native:ultracode`。

- **Agent 没有的档位会报错**，而且是在启动任何东西之前。在 profile 上设置 `effort_fallback: nearest` 后，
  虎符会改用最接近的一档并写明。`defaults.effort` 要宽松一些：没有这一档的 Agent 用自己的默认值，并给出警告。
- **具体模型的档位可能比 Agent 少。** Agent 公布了的，`hufu models` 会列出来。
- **模型 id 原样传给 Agent。** 虎符自己不维护模型列表，这个 id 存不存在由 Agent 判断。

每个 Agent 有哪些档位、虎符具体传什么，见用户指南：
[Model and effort](doc/guide/user-guide.md#model-and-effort)。

### 在命令行里

```console
$ hufu models codex                                         # Agent 提供哪些模型
$ hufu run -a codex -m gpt-6.2-sol -e high "检查 src/auth 里有没有竞态问题"
$ hufu profile add codex-deep --adapter codex-cli --model gpt-6.2-astra --effort xhigh \
    --description "困难的设计和排错工作"
$ hufu profile set agy --effort-fallback nearest
$ hufu config set defaults.effort medium
$ hufu run -a codex -m gpt-6.2-sol -e high --dry-run "x"    # 只打印命令行，不启动
```

## 任务派给谁

配置了多个执行者时，虎符不会自己把任务摊给它们。**每个任务都要点名一个 profile 或一个账号池**，
这个名字由谁来写，取决于谁在指挥：

| 谁在指挥 | 谁来选执行者 | 怎么选 |
|---|---|---|
| 你的 Agent，一个任务一个任务地派（`hufu_submit`） | 你的 Agent | 它先读 `hufu_agents`（每个 profile 能做什么、用什么模型、描述是什么），再在 `agent` 里写上一个 profile 或账号池的名字 |
| 一个 mission（`hufu_mission_start`） | advisor：一个 profile；advisor 是 `caller` 时就是你的 Agent 自己 | 它拿到执行者名单，写出一份计划，计划里每个任务都点名其中一个。虎符检查这份计划，然后执行 |
| 上面两种情况里，点的名字是**账号池** | 虎符 | 按这个池的策略挑出一个成员 |

`hufu run` 不带 `-a` 时，任务交给 `roles.executors` 里的第一个。`hufu_submit` 必须写明 agent。

**逐个任务派发。** 你通过自己的 Agent 来指挥：

> 让 Codex 在 worktree 里修好失败的 auth 测试，同时让 Antigravity 更新 API 文档。两个都完成后
> 告诉我。

你的 Agent 会发起两次 `hufu_submit`，一次是 `"agent": "codex"`，一次是 `"agent": "agy"`，都带上
`"permission": "workspace-write"` 和 `"isolation": "worktree"`，然后用一次 `hufu_wait` 同时盯着
两个作业：

```jsonc
// hufu_wait：两个作业中先结束的那个一结束就返回
{ "jobs": ["j_7k2m9x4qpd", "j_3n8c5w1zte"] }
```

```console
$ hufu wait --any j_7k2m9x4qpd j_3n8c5w1zte
$ hufu logs j_3n8c5w1zte -f | grep --line-buffered -E 'state|answer|error'
```

**结果怎样送到你的 Agent 手上。**

- **先结束的作业马上回报**，并带上它最终回复的结尾（Agent 通常把结论写在最后）。其余的列在 `pending` 里，
  接着等它们即可。
- **在 Claude Code 里，等待在后台进行。** 你的 Agent 可以继续做别的事，作业结束时以任务通知的形式收到结果；它空闲时
  收到结果会自己接着处理。其他宿主最多等 `timeout_s`（默认 50 秒）就会拿到回复，然后由 Agent 再次调用。
- **想看实时进度也可以。** 在 Claude Code 的 Monitor 工具里运行 `hufu logs <job> -f`，每条事件一发生就会交给你的
  Agent。

详见用户指南：[Hearing back from a job](doc/guide/user-guide.md#hearing-back-from-a-job)。

### 账号池：可以互相替代的执行者

账号池用来放可以互相顶替的 profile，典型情况是同一个 Agent
的多个账号。

> 把我的两个 Codex 账号组成一个池，轮流使用。

```jsonc
// hufu_pool_set
{ "name": "codex-any", "members": ["codex", "codex-work"], "strategy": "round-robin" }
```

- 提交时虎符先给成员排序：`failover` 保持配置里的顺序，`round-robin` 每来一个作业就从下一个
  成员开始，`least-busy` 把正在运行的作业最少的成员排在最前。
- 按任务的要求接不了这个任务的成员（它没有这个权限档位或这档思考强度）会被排除，并给出警告。
  剩下的第一个成员运行作业。
- 只有当正在运行的成员没有安装、没有登录或者被限流时，作业才会换到下一个成员。Agent 把活干错了，
  不会换一个账号重做。
- 已知额度用完的成员会排到最后，直到额度重置。
- 任务上写明的 `model` 或 `effort` 会跟着作业走，不管最后是哪个成员运行。没写的话，每个成员用
  自己的设置。

### mission：由 advisor 分配

在 mission 里，advisor 负责规划、分配任务和复核。

> 启动一个虎符 mission：把 HTTP 客户端迁移到 async/await，保持测试通过。由 Claude 规划和审查，
> codex-deep、codex-any 和 agy 干活。

```jsonc
// hufu_mission_start
{
  "goal": "把 HTTP 客户端从回调风格迁移到 async/await，保持测试通过",
  "advisor": "claude",
  "executors": ["codex-deep", "codex-any", "agy"]
}
```

- 名单就是 `executors`；不写时用 `roles.executors`。对名单里的每一项，advisor 能看到它的描述、
  权限档位、思考强度档位、模型和账号。名单之外的它看不到。
- 计划里的每个任务点名名单中的一项，还可以指定权限档位和思考强度。它不能指定模型：想让 advisor
  在几个模型之间选，就把每个模型各做成一个 profile（像上面的 `codex-deep`），并在描述里写清楚它
  擅长什么。
- 虎符用和 `hufu run` 相同的规则校验计划。如果计划点了名单之外的 Agent，或者要求了所选 Agent
  做不到的事，计划会退回给 advisor 改一次；第二次还不合格，mission 就失败。
- 任务按计划里的顺序启动，前提是它依赖的任务都已被接受；同时运行的任务数不超过
  `missions.max_parallel`（默认 1）。
- advisor 要求返工的任务会回到同一个执行者手里；如果这个 Agent 支持恢复会话，就在原来的会话里
  继续。一个任务失败后，依赖它的任务会被跳过。

### 自己当 advisor 的 mission

即使虎符启动不了你的 Agent（比如 Claude Desktop），它也可以当 mission 的 advisor：把 advisor 设成
`caller`。这样虎符不会启动任何 Agent 去规划或复核，而是去问调用它的那个 Agent；中间的事都由虎符来做：
检查计划，按顺序或并行运行任务，跑验收检查，把要返工的任务再派一轮，并守住预算。

> 你自己当虎符的 advisor。然后启动一个 mission，把 HTTP 客户端迁移到 async/await：你来规划，
> codex-deep 和 agy 干活，每个任务都由你复核。

```jsonc
// hufu_config_set
{ "key": "roles.advisor", "value": "caller" }

// hufu_mission_start：计划可以一起给，也可以之后用 hufu_mission_answer 给
{
  "goal": "把 HTTP 客户端从回调风格迁移到 async/await，保持测试通过",
  "executors": ["codex-deep", "agy"],
  "review": "always",
  "plan": { "tasks": [
    { "id": "core", "title": "迁移客户端", "prompt": "...", "agent": "codex-deep", "permission": "workspace-write" },
    { "id": "docs", "title": "更新文档", "prompt": "...", "agent": "agy", "permission": "workspace-write", "depends_on": ["core"] }
  ] }
}

// 有任务等你复核时 hufu_mission_wait 就会返回；用 hufu_result 看执行结果。
// hufu_mission_answer
{ "mission": "m_...", "task": "core", "verdict": "revise", "follow_up": "保留回调 API，做成一层薄封装" }
```

- mission 在等什么，列在 `needs` 里。启动时没给计划的话，它先要计划，并附上目标、执行者名单和规则。
- 跑不了的计划会被拒绝并列出全部问题，什么都不会启动。
- 复核结论是 `accept`（通过）、`revise`（返工，`follow_up` 会交给同一个执行者）或 `abort`（停止）。验收检查没通过时，
  `accept` 也不能让任务过关。
- `review` 决定什么时候问你：`on_failure`（默认，只在任务失败时）、`always`（每次都问）或 `never`（从不问）。

命令行：`hufu mission start --advisor caller --plan plan.yaml "<目标>"`，`hufu mission wait <id>`
（mission 在等你时以退出码 9 结束），以及 `hufu mission answer <id> --plan <文件>` 或
`--task <id> --verdict accept|revise|abort`。

**并发限制在任何情况下都生效。** 同时运行的作业不超过 `limits.max_concurrent_jobs`（默认 4），
`limits.per_profile.<name>` 限制单个 profile。超出限制的作业处于 `queued` 状态等待，不会被转给
别的执行者。等待的作业按提交顺序启动，`hufu status` 会说明它卡在哪个限制、前面还有几个作业。

更多细节见用户指南：[自己当 advisor](doc/guide/user-guide.md#advising-a-mission-yourself)、
[账号池](doc/guide/user-guide.md#pools)、
[模型和思考强度](doc/guide/user-guide.md#model-and-effort)、
[mission](doc/guide/user-guide.md#7-missions)。

## 验收结果并合回来

Agent 说“完成了”并不能证明什么。给任务加上验收条件，Agent 做完后由虎符亲自检查：

> 让 Codex 在 worktree 里把并发调用的 token 刷新合并成一次。只能改 src/auth 和它的测试，auth 测试必须通过。

```jsonc
// hufu_submit
{
  "agent": "codex",
  "prompt": "修改 src/auth/refresh.ts，让并发的调用方共用同一次进行中的刷新。……",
  "permission": "workspace-write",
  "isolation": "worktree",
  "acceptance": [
    { "command": "npm test -- auth" },
    { "paths": { "allow": ["src/auth/**", "test/auth/**"] } }
  ]
}
```

```console
$ hufu run -a codex -p workspace-write --isolation worktree \
    --accept "npm test -- auth" --allow-path "src/auth/**" --allow-path "test/auth/**" "……"
```

之后 `hufu_result`（`hufu result <job>`）按这个顺序看：

| 字段 | 回答什么问题 |
|---|---|
| `state` | 跑完了吗？没跑完的话，`reason` 写明原因，比如 `auth_required`、`rate_limited` |
| `verdict` | 工作合格吗？`accepted`、`rejected`，没有设验收条件时是 `unchecked`。运行成功但工作不合格是可能的，`tally` 会指出哪一项没通过 |
| `denied_actions`、`tool_failures`、`warnings` | 有什么是 Agent 没能做到的？ |
| `changes` | 改了哪些文件，在哪个分支上？ |
| `final_message` | Agent 自己怎么说？ |

**使用 `isolation: worktree` 时**，作业在自己的一份检出里工作，分支是 `hufu/<job>`，它的全部改动都会提交在这个分支上。
检出从你最近一次提交开始，不包含没提交的改动，也不包含 `node_modules` 这类被 git 忽略的文件。虎符不会自己合并：对 Agent 说
“合并进来”，或者自己运行 `git diff HEAD...hufu/<job>` 和 `git merge hufu/<job>`。

**还不满意？** 直接说要改什么。消息会送进同一个作业的会话，并重新跑同样的验收检查。

每种 `reason` 该怎么处理，见用户指南：[Reading the result](doc/guide/user-guide.md#reading-the-result)。
全部检查方式：[Acceptance checks](doc/guide/user-guide.md#6-acceptance-checks)。

## 作业运行中插话

任务交出去才发现说错了，或者又想起一件事？直接告诉这个作业，就像在 Claude Code 工作时直接打字一样，
不用再开一个新作业：

> 告诉 j_7k2m9x4qpd 用蓝色主题。然后让它停一下，先去读文档。

```jsonc
// hufu_send：默认在 Agent 当前的工具调用结束后，消息立刻送到它手上
{ "job": "j_7k2m9x4qpd", "message": "Use the blue theme" }

// interrupt：像按 Esc 一样让 Agent 马上停下，保留会话和已做的工作，再把消息交给它
{ "job": "j_7k2m9x4qpd", "message": "Stop, read the docs first", "mode": "interrupt" }
```

```console
$ hufu send j_7k2m9x4qpd "use the blue theme"
$ hufu send --interrupt j_7k2m9x4qpd "stop, read the docs first"
$ hufu send --queue j_7k2m9x4qpd "after that, update the changelog"
```

| 方式 | 在 Claude Code 里相当于 | 会发生什么 |
|---|---|---|
| `steer`（默认） | 它工作时直接打字 | 当前的工具调用一结束，Agent 就在这一轮里收到消息；如果这一轮先结束了，消息就开启下一轮 |
| `interrupt` | 先按 Esc 再打字 | Agent 马上停下并收到消息；会话和文件里已做的工作都保留 |
| `queue` | | 等 Agent 做完这一轮再交给它 |

作业始终还是同一个作业：同一个 Agent、会话、工作区、模型和权限档位，最后只有一个结果、一次合符检查。所有 Agent
都支持。Claude Code、pi、ACP Agent 和用 `codex-app` profile 的 Codex 可以边运行边接收消息；其他 Agent 会在当前工具
调用结束后停下，再在同一个会话里接着做（print 模式的 Kimi Code 会带着全部消息重新开始），要多花几秒钟，所以把要说的
放在一条消息里。

- 作业还没开始时发的消息，会并入它的提示词。作业已经结束后发的消息，会在一个新作业里接着做，沿用同一个会话和
  工作区（`continued_as`）。
- 消息不会丢：实在送不到的，会列在结果的警告里。
- 时间限制覆盖所有轮次的总和。

详见用户指南：[Talking to a running job](doc/guide/user-guide.md#talking-to-a-running-job)。

## 让作业先来问你

权限档位之外的操作默认直接拒绝，Agent 会跳过它继续做。想自己决定的话，说一声就行：

> 让 Claude Code 修好 /work/app 的构建，遇到它没有权限做的事先问我。

```jsonc
// hufu_submit
{ "agent": "claude", "cwd": "/work/app", "permission": "workspace-write", "approvals": "ask",
  "prompt": "Fix the build" }

// 作业一有问题，hufu_wait 就带着问题返回
{ "ask": { "tool": "Bash", "kind": "execute", "detail": "npm install left-pad", "why": "..." } }

// hufu_approve：只对这一个操作放行或拒绝
{ "job": "j_7k2m9x4qpd", "allow": false, "reason": "no new dependencies" }
```

```console
$ hufu run -a claude -p workspace-write --approvals ask --wait "Fix the build"   # 退出码 9：有问题等你回答
$ hufu approve j_7k2m9x4qpd                        # 或者 --deny --reason "no new dependencies"
```

每次回答只对那一个操作有效。10 分钟没人回答就按拒绝处理，所以作业不会一直卡着。不主动要求就不会问，mission 从不
提问。Claude Code、`codex-app` profile 和 ACP Agent 支持。详见用户指南：
[Answering a job's questions](doc/guide/user-guide.md#answering-a-jobs-questions)。

## 带上图片，从同一个会话试两种做法

> 把这张截图给 Codex，让它修好页头。

```jsonc
// hufu_submit
{ "agent": "codex", "permission": "workspace-write", "images": ["/work/shots/header.png"],
  "prompt": "页头盖住了 logo，见截图。请修好。" }
```

> 接着刚才那个作业的分析，用缓存和不用缓存各试一次。

```jsonc
// hufu_resume，两次：各自在会话的一份副本里继续
{ "job": "j_7k2m9x4qpd", "prompt": "用缓存来解决", "fork": true }
{ "job": "j_7k2m9x4qpd", "prompt": "不用缓存来解决", "fork": true }
```

复制的只是对话，不包括文件：两次都在第一个作业的工作区里进行，所以要写文件的话，让它们一个做完再做下一个。命令行里对应
`hufu run --image <文件>` 和 `hufu resume --fork`。详见用户指南：[图片](doc/guide/user-guide.md#images-with-a-task)、
[从同一个会话试两种做法](doc/guide/user-guide.md#trying-two-ways-from-one-session)。

## 查看各账号的剩余额度

> 我的几个 Codex 账号和 Antigravity 还剩多少额度？

```jsonc
// hufu_usage
{ "agents": ["codex-any", "agy"] }
```

```console
$ hufu usage codex-any agy
```

虎符直接问各个 Agent，不发送任何 prompt，然后列出每项额度用了多少、什么时候重置。Codex、Antigravity 和 Grok Build 2.x
可以查；Claude Code 只在作业运行中报告，虎符会记下来。额度用完的账号会在 `hufu agents` 里标出，账号池把它排到最后，直到
额度重置，不会每个作业都先在它身上碰一次壁。整个过程不读取任何登录信息。详见用户指南：
[Usage limits](doc/guide/user-guide.md#usage-limits)。

## 保持磁盘整洁

使用 `isolation: worktree` 的作业或 mission 会在自己的 git worktree 里工作，也就是
`~/.hufu/worktrees` 下的一份完整仓库副本。一个 worktree 连续 30 天没有作业用过，虎符就会自动删除它，
超过 30 天的作业记录也一并清理。作业占的磁盘大多是 Agent 的原始输出，它在作业结束 7 天后删除，
作业的事件和结果照常保留。你也可以随时手动清理，或者让 Agent 来做：

> 虎符现在占了多少磁盘？把一周没人动过的 worktree 清理掉。

```jsonc
// hufu_prune：先试运行，你同意后去掉 dry_run 再执行
{ "worktrees_older_than": "7d", "dry_run": true }
```

返回结果会列出要删除的内容、释放的字节数，以及虎符现在占用的磁盘空间。命令行的写法：

```console
$ hufu prune --dry-run                    # 看看会删什么、虎符占了多少磁盘
$ hufu prune --worktrees-older-than 7d
$ hufu prune --raw-older-than 0s          # 立即删除已结束作业的 Agent 原始输出
```

- 还在进行的工作一概不碰，它正在用的 worktree 也不碰。
- 分支 `hufu/<job>` 上有工作成果就一定保留。worktree 里没提交的改动，会在删除前先提交到这个分支。
- 清理每小时运行一次：有守护进程时由守护进程执行，没有时在作业结束后执行。30 天和 7 天分别由
  `retention.worktree_max_age` 和 `retention.raw_max_age` 设置，设为 `off` 则一直保留，直到你手动删除。

详见用户指南：[Freeing disk space](doc/guide/user-guide.md#freeing-disk-space)。虎符写下的每个文件、
以及它什么时候被删除，见[落盘文件](doc/technical/storage.md)。

## 版本和路线图

| 版本 | 主题 | 状态 |
|---|---|---|
| **M0 至 M5** | 核心和命令行、多种 Agent、mission 和合符检查、守护进程、账号池和 MCP 服务、computer use 路由、自更新 | ✅ 已实现 |
| **1.0** | 按各 Agent 最新版本全面更新适配器，新增 `xhigh` 和 `hufu models`，发布第一个正式版 | ✅ 已发布 |
| **1.1** | Grok Build 适配器（Cursor 的 CLI 已并入 Grok Build）、Fable 5.2、固定 Codex 的审批策略、ACP 速度选项 | ✅ 已发布 |
| **1.1.2** | 磁盘清理：旧 worktree 自动删除，`hufu prune` 覆盖虎符的全部磁盘占用，Agent 可用 `hufu_prune` | ✅ 已发布 |
| **1.1.3** | 调用方当 advisor：Claude Desktop 或任何调用虎符的 Agent 可以自己规划和复核 mission | ✅ 已发布 |
| **1.2.0** | 作业运行中插话（`hufu send`、`hufu_send`），Claude Code、pi、Codex app server 和 ACP 直接把消息送进运行中的 Agent；每个作业、虎符写下的每个文件都有明确的寿命 | ✅ 已发布 |
| **1.3.0** | 结果及时送到你的 Agent：等待在第一个作业结束时就带着它回复的结尾返回，长回复保住结论，Claude Code 把等待当作后台任务运行 | ✅ 已发布 |
| **1.4.0** | Codex 又能加载虎符的 MCP 服务，Cursor 旧版 CLI 不在时 `cursor` profile 改用 Grok Build 运行，适配器全部跟上各 Agent 的当前版本；`full-access` 以下的作业能自己走得更远，MCP 工具调用并行处理 | ✅ 已发布 |
| **1.5.0** | 查看各账号剩余额度（`hufu usage`），作业做权限之外的事之前先问你（`approvals: ask`），任务可以带图片，在会话副本里继续；工具调用失败会说明原因，排队的作业按顺序启动，空闲的守护进程占用的 CPU 大幅减少 | ✅ 已发布 |
| **1.5.1** | 虎符 skill 重写并打进程序，`hufu setup` 给每个能加载 skill 的宿主装上它；某一份过期时 `hufu doctor` 会提示 | ✅ 已发布 |

详见 [doc/roadmap.md](doc/roadmap.md)。

## 文档

文档正文为英文。

| 文档 | 内容 |
|---|---|
| [Agent 安装指南](doc/guide/agent-install.md) | Agent 替你安装、初始化、配置并检查虎符时所遵循的步骤 |
| [用户指南](doc/guide/user-guide.md) | 全部命令、配置参考、MCP 工具、常见用法 |
| [虎符 skill](src/integrations/claude-code/SKILL.md) | Agent 怎样派活、跟踪作业、判断结果 |
| [发布说明](doc/releases/) | 每个版本的新增、变更和修复，含中文 |
| [需求](doc/requirements/requirements.md) | 目标、用户、场景、功能性和非功能性需求 |
| [Agent 调研](doc/research/agent-landscape.md) | 各 Agent 如何无人值守地驱动；Agent Client Protocol |
| [同类项目与命名](doc/research/prior-art.md) | 现有的编排工具，以及虎符的不同之处 |
| [computer use 调研](doc/research/computer-use.md) | 虎符从 LCU 项目借鉴了什么 |
| [架构](doc/architecture/architecture.md) | 组件、角色、作业和 mission 的生命周期、安全模型 |
| [技术设计](doc/technical/technical-design.md) | crate 划分、配置、任务规格、作业存储、mission、测试 |
| [适配器契约](doc/technical/adapter-contract.md) | 适配器接口；各 Agent 的权限和思考强度映射 |
| [落盘文件](doc/technical/storage.md) | 虎符写下的每个文件，以及它什么时候被删除 |
| [部署](doc/deployment/deployment.md) | 安装、配置、接入宿主、运维、发布 |
| [云端环境](doc/deployment/cloud-environment.md) | 云端开发会话需要什么 |
| [决策记录](doc/adr/README.md) | 设计为什么是现在这样 |

完整索引：[doc/README.md](doc/README.md)。

## 仓库结构

```text
hufu/
├── README.md            英文说明
├── README.zh-CN.md      本文件
├── AGENTS.md            给 Agent 的指引：安装、使用或修改代码时分别该看什么
├── llms.txt             同样的内容，以链接索引的形式提供给 Agent 和爬虫
├── CONTRIBUTING.md
├── LICENSE              Apache-2.0
├── .github/workflows/   Linux、macOS、Windows 三平台 CI；发布流程
├── doc/                 所有文档：需求、调研、架构、技术设计、用户指南、部署、决策记录、示例
└── src/                 所有代码：Cargo workspace 及其测试、安装脚本、各 Agent 的集成文件
```

## 名字的由来

虎符是古代调兵的凭证，铸成两半：君主持一半，在外的将领持另一半，两半合上、对得上，军令才算数。

这个项目借用了其中两层意思。**谁持符谁调兵**：advisor 是一个角色，而不是某个固定的程序。
**合符才算数**：任务规格和执行结果要对得上，工作才会被接受。

## 欢迎提 issue 和参与贡献

你的反馈会让下一个版本更好。任何问题都欢迎
[提 issue](https://github.com/kverona-ai/hufu/issues)：bug、某个 Agent 的表现和虎符预期的不一样、缺了
某个模型或思考强度档位、使用上的疑问，或者新的想法。最有帮助的反馈会写明用的是哪个 Agent、什么版本
（`hufu agents --probe`），运行了什么（`--dry-run` 会给出完整命令行），以及发生了什么
（`hufu logs <job> --raw`、`hufu --json result <job>`），并去掉其中的隐私信息。

也欢迎提交 pull request，[CONTRIBUTING.md](CONTRIBUTING.md) 说明了文件该放在哪里、需要通过哪些检查。

## 许可证

[Apache License 2.0](LICENSE)
