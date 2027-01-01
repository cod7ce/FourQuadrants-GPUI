---
name: si
description: Control 肆 · ONES (FourQuadrants-GPUI) tasks, Eisenhower quadrants, Island pins, schedules, reminders, progress notes, weekly Markdown notes, carry-forward, and exports via the local `si` CLI with live GUI hot-sync. Use when the user mentions 肆, 四象限, 灵动岛 Pin, 周笔记, 结转, or asks to add, query, schedule, break down, complete, or summarize tasks in 肆 · ONES.
---

# `si` — 肆 · ONES CLI Skill

`si` controls the local macOS **肆 · ONES** (`FourQuadrants-GPUI`) Eisenhower matrix app.

- **Online hot-sync**: when `肆 · ONES.app` is running, `si` talks over its `0600` Unix Domain Socket (`ipc.sock`) so every change immediately refreshes the main window, standalone task dialog, top **Island** pinned bar, macOS reminders, and **⌘Z** undo stack—never conflicting with `Store`'s optimistic lock.
- **Offline fallback**: when the app is not running (or when `--data <path>` is passed), `si` falls back to direct `Store` persistence with file lock, `.bak` backup, and validation.
- **JSON output**: always pass `--json` (also auto-enabled when stdout is piped) for deterministic parsing. Check `ok`, `mode` (`"ipc"` or `"direct"`), `data`, and `error.code`.

## Safety Boundaries (Tiered Confirmation)

1. **Routine reads & writes — execute directly** (user can undo in-app with `⌘Z`):
   - Querying/searching tasks, tags, notes, exports
   - Creating tasks/subtasks (`si task add`), updating fields/tags/links (`si task edit`)
   - Scheduling due dates & reminders (`si task schedule`), moving quadrants/weeks (`si task move`), reparenting (`si task reparent`)
   - Marking done/reopen (`si task done` / `reopen`), pinning/unpinning to Island (`si task pin` / `unpin`)
   - Appending progress notes (`si progress add`) and appending weekly notes (`si note append`)
2. **Destructive or bulk operations — preview first, confirm with user, then pass `--yes`**:
   - **Delete** (`si task delete`): run `--dry-run --json` first to show the task and cascaded subtask count; ask the user before running with `--yes`.
   - **Bulk carry-forward** (`si carry --from ...` or multiple `--ids`): run `--dry-run --json` first to show each task's carry action (`move`, `copy_parent_and_move_unfinished_children`, `mark_parent_completed`); ask the user before running with `--yes`.
   - **Full overwrite of a weekly note** (`si note set`): prefer `si note append` unless the user explicitly asks to replace the whole note.
3. **Draft & rich-text protection**:
   - Never touch `data.json` directly with scripts; always use `si`.
   - If `si` returns `DRAFT_CONFLICT`, tell the user which task fields or weekly note currently have unsaved edits in `肆 · ONES`, and ask them to save/close first—never force-overwrite.
   - Task `richContent` (RTFD) and weekly note image attachments are preserved automatically by `si`.

## Core Commands

```sh
# Health check (app live status, IPC mode, counts, open drafts)
si doctor --json
si tag list --json

# Query & search (week: this | next | prev | -1w | +1w | YYYY-MM-DD | all)
si task list --week this --status open --json
si task list --due today --json
si task list --overdue --json
si task list --unplanned --week this --json
si task list --pinned --json
si task search "关键词" --tag ONES --quadrant q1 --json
si task show <short-id> --json
si task show --issue ONES-123 --json

# Create (quadrant: q1 紧急且重要 | q2 重要不紧急 | q3 紧急不重要 | q4 不紧急不重要)
si task add "任务标题" --quadrant q1 --tag ONES --due "today 18:30" --remind "today 18:00" --pin --json
si task add --parse "ONES-4821 修复超时 https://ones.cn/..." --quadrant q1 --dedupe-issue --json
si task add "子任务标题" --parent <parent-short-id> --json

# Mutate (idempotent done/reopen/pin/unpin; short IDs of 6-8 chars work)
si task done <id> --json
si task reopen <id> --json
si task pin <id> --json
si task unpin <id> --json
si task schedule <id> "tomorrow 18:30" --remind "tomorrow 18:00" --json
si task move <id> --quadrant q1 --week next --json
si task reparent <id> --parent <parent-id> --json
si task reparent <id> --top-level --json
si task edit <id> --title "新标题" --append-notes "补充说明" --add-link "https://..." --json

# Delete (preview first, then --yes after user confirms)
si task delete <id> --dry-run --json
si task delete <id> --yes --json

# Progress & weekly notes
si progress add <id> "完成联调并提交 PR" --json
si progress list <id> --json
si note get --week this --json
si note append --week this "### 今日结论\n- ..." --json

# Carry-forward & exports
si carry --from -1w --to this --dry-run --json
si carry --from -1w --to this --yes --json
si export --week this --format markdown --plain
si export --week this --format ai-brief --json
```

## Common Workflows

- **Morning Triage**: Run `si task list --overdue --json` and `si task list --week this --status open --json`, recommend today's Top 3, and after confirmation run `si task schedule <id> today` + `si task pin <id>` to light up the top Island bar.
- **Break Down a Task**: Inspect via `si task show <id> --json` (remember `MAX_TASK_DEPTH = 3`), propose subtasks, preview with `--dry-run` if requested, then create with `si task add "..." --parent <id>`.
- **Daily Wrap-up / Weekly Report**: Append task progress with `si progress add`, append daily highlights with `si note append`, and generate weekly reports from `si export --week this --format ai-brief --json`.

## Exit Codes

- `0`: success
- `1`: I/O or unexpected error
- `2`: invalid CLI arguments
- `3`: task/tag not found or ambiguous short ID (check `error.details.candidates`)
- `4`: domain validation error (e.g. task depth > 3, cycle, invalid DST time)
- `5`: `DRAFT_CONFLICT` (unsaved draft in GUI task dialog / rich editor / weekly note)
- `6`: `ConfirmationRequired` (destructive/bulk command needs `--yes` after user confirmation)
