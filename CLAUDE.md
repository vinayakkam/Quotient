# Quotient

AI operations copilot for Indian micro and small businesses (TechSiege 2026). Plan: `docs/plan.md`. Tasks: `docs/TaskSplit.md`.

## Attribution: never credit Claude

- Never add `Co-Authored-By: Claude ...`, `Generated with Claude Code`, `claude.ai/code` session links, or any other AI attribution to commits, PR titles, PR descriptions, review comments, issues, code comments or docs.
- Commit author is always the human running the session. Claude must never appear in the GitHub contributors list.
- `.claude/settings.json` turns off Claude Code's built-in attribution for everyone. Do not remove it.
- Before pushing, check: `git log origin/main..HEAD --format=%B | grep -i 'co-authored-by: claude'` must print nothing.

## Git workflow

- One branch per task, named as in `docs/TaskSplit.md` (for example `p1/t3-agent-loop`). Create it from the latest `main` only when the task starts.
- Never commit to `main` directly. Never merge locally. Push the task branch and open a pull request into `main`.
- Pull `main` often and rebase the task branch on it before pushing.
- Small, focused commits in Conventional Commits style (`feat(agent): ...`, `docs: ...`).
- Push only when asked or when opening a task's pull request. Never force-push `main`.

## Priorities

- Functionality first. UI is minimal until the enquiry-to-payment loop works through the API.

## Stack

- Rust workspace: `crates/server` (axum), `crates/agent` (Groq LLM client, agent loop), `crates/core` (SQLite data layer).
- TypeScript + Vite web client in `web/`.
- LLM: Groq OpenAI-compatible API, `GROQ_API_KEY`, default model `openai/gpt-oss-120b`.

## Commands

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run -p quotient-server        # API on :3000
cd web && pnpm install && pnpm dev  # web on :5173
```
