# Hufu Documentation

All project documents live in this directory. Code lives in [`src/`](../src/README.md).

## Start here

| If you want to know… | Read |
|---|---|
| How to have your agent install it (the main way) | [Agent install guide](guide/agent-install.md) |
| How to install and use it yourself | [User guide](guide/user-guide.md) |
| What Hufu is for and what it must do | [Requirements](requirements/requirements.md) |
| How the system is put together | [Architecture](architecture/architecture.md) |
| What is built and what is next | [Roadmap](roadmap.md) |

## Map

```text
doc/
├── README.md                     this index
├── roadmap.md                    milestones M0 to M5, releases 1.0 to 1.5, ideas for later
├── guide/
│   ├── agent-install.md          the steps an agent follows to install and configure Hufu
│   └── user-guide.md             every command, configuration reference, MCP tools, recipes
├── requirements/
│   └── requirements.md           goals, users, scenarios, FR and NFR lists, decisions
├── research/
│   ├── agent-landscape.md        how each agent is driven headlessly; ACP; verified facts
│   ├── computer-use.md           reference study of LCU for computer-use routing
│   └── prior-art.md              existing orchestrators, positioning, the name
├── architecture/
│   └── architecture.md           components, roles, job and mission lifecycles, security
├── technical/
│   ├── technical-design.md       stack, crates, config, task spec, job store, runner, missions, MCP, tests
│   ├── adapter-contract.md       adapter interface, permission and effort mapping, per-agent notes
│   └── storage.md                every file Hufu writes, and when it is removed
├── deployment/
│   ├── deployment.md             install, configure, connect hosts, operate, release
│   └── cloud-environment.md      what cloud development sessions need
├── releases/                     the text of each release, in English and Chinese
├── adr/                          architecture decision records
├── examples/                     sample configuration, task and mission files
└── assets/                       images used by the README and documents
```

## By category

### Using Hufu
- [Agent install guide](guide/agent-install.md): written for a coding agent that was asked to
  install or configure Hufu. [`AGENTS.md`](../AGENTS.md) and [`llms.txt`](../llms.txt) in the
  repository root point to it
- [User guide](guide/user-guide.md)

### Requirements
- [Requirements](requirements/requirements.md)

### Research
- [Agent landscape](research/agent-landscape.md): what Codex, Claude Code, Grok Build, Antigravity, Kimi Code,
  pi and others offer for non-interactive use, with the evidence level of each claim
- [Prior art, positioning and naming](research/prior-art.md)
- [Computer use: reference study of LCU](research/computer-use.md)

### Architecture
- [Architecture](architecture/architecture.md)
- [Decision records](adr/README.md)

### Technical design
- [Technical design](technical/technical-design.md)
- [Adapter contract](technical/adapter-contract.md)
- [Storage](technical/storage.md): every file Hufu writes, who writes it, and when it goes
- [Examples](examples/): [configuration](examples/config.yaml), [task](examples/task.yaml),
  [mission](examples/mission.yaml)

### Deployment
- [Deployment and operations](deployment/deployment.md)
- [Cloud development environment](deployment/cloud-environment.md)
- [Release notes](releases/): [1.5.1](releases/v1.5.1.md), [1.5.0](releases/v1.5.0.md), [1.4.0](releases/v1.4.0.md), [1.3.0](releases/v1.3.0.md), [1.2.1](releases/v1.2.1.md), [1.2.0](releases/v1.2.0.md), [1.1.3](releases/v1.1.3.md), [1.1.2](releases/v1.1.2.md), [1.1.1](releases/v1.1.1.md), [1.1.0](releases/v1.1.0.md), [1.0.0](releases/v1.0.0.md)

## Conventions

- **Language.** Documents are written in English. The README also has a
  [Chinese version](../README.zh-CN.md).
- **Status header.** Every document starts with a small table giving its status and the date it was
  last updated.
- **Evidence.** Claims about third-party tools carry an evidence mark and a source. The marks are
  defined in the [agent landscape](research/agent-landscape.md).
- **Diagrams** are written in Mermaid inside the Markdown files, so they render on GitHub and are
  reviewed as text.
- **Decisions** that shape the system get a record under [`adr/`](adr/README.md). Documents link to
  the record instead of repeating the argument.
- **New documents** go into the matching category folder and are added to this index.
