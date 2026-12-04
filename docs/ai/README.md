# AI-assisted development

| Tool | Instructions | Config | Commands |
| --- | --- | --- | --- |
| Claude Code | `CLAUDE.md` (imports `AGENTS.md`) | `.claude/settings.json` | `.claude/commands/` |
| Gemini CLI | `GEMINI.md` (imports `AGENTS.md`) | `.geminiignore` | `.gemini/commands/` |
| opencode | `AGENTS.md` (read directly) | `opencode.json` | `.opencode/commands/` |

Available in all three: `/check`, `/milestone M0`, `/secrecy-review`.

- Change project rules in `AGENTS.md`.
- Change command wording in `docs/ai/prompts/`.
- The config files only add restrictions (secret files, push confirmation). They are guard rails, not a security boundary.
- Keep personal settings and API keys out of the repository.

## Skills

Project skills live in `.claude/skills/` (Claude Code loads them on demand; opencode also reads this folder). They are third-party, MIT licensed, copied unchanged. Project rules in `AGENTS.md` and the plan always win over a skill.

| Skill | Source | Used for |
| --- | --- | --- |
| `rust-best-practices` | [apollographql/skills](https://github.com/apollographql/skills) | Idiomatic Rust, ownership, errors, performance, docs. All crates |
| `rust-engineer` | [Jeffallan/claude-skills](https://github.com/Jeffallan/claude-skills) | Async/tokio, error handling, traits. `store` writer task, `server` SSE and timers |
| `rust-testing` | [affaan-m/everything-claude-code](https://github.com/affaan-m/everything-claude-code) | Unit, integration, async and property tests. `election-core` proptests (M1) |

Not installed on purpose: generic security and SQL migration skills target other stacks. Use `/secrecy-review` for ballot-secrecy checks.
