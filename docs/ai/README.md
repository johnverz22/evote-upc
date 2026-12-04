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
