//! Pure-Rust command model and execution engine shared by the `si` CLI and the
//! in-app Unix Domain Socket IPC server.
//!
//! All domain mutations validate against `Document::validate()`, preserve RTFD
//! `rich_content` and note attachments verbatim, and check live GUI draft
//! state (`LiveContext`) before mutating fields that the user is actively
//! editing.

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::export;
use crate::model::{
    Document, MarkdownNote, ProgressNote, SCHEMA_VERSION, Task, WeekNote, quadrant_flags,
    week_start,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidArgs,
    NotFound,
    AmbiguousId,
    ValidationError,
    DraftConflict,
    ConfirmationRequired,
    IoError,
}

impl ErrorCode {
    pub fn exit_code(self) -> i32 {
        match self {
            Self::InvalidArgs => 2,
            Self::NotFound | Self::AmbiguousId => 3,
            Self::ValidationError => 4,
            Self::DraftConflict => 5,
            Self::ConfirmationRequired => 6,
            Self::IoError => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl OpError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(code: ErrorCode, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }
}

impl std::fmt::Display for OpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for OpError {}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveContext {
    pub app_pid: Option<u32>,
    pub app_version: Option<String>,
    pub data_path: Option<String>,
    pub socket_path: Option<String>,
    pub backup_exists: Option<bool>,
    pub open_editor_task_id: Option<String>,
    pub open_editor_dirty_fields: Vec<String>,
    pub rich_session_task_ids: Vec<String>,
    pub active_note_week: Option<NaiveDate>,
    pub note_has_unsaved_draft: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusFilter {
    Open,
    Done,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportFormat {
    Markdown,
    AiBrief,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Doctor,
    TagList,
    TaskList {
        week: Option<String>,
        status: Option<StatusFilter>,
        quadrant: Option<String>,
        tag: Option<String>,
        due: Option<String>,
        overdue: bool,
        unplanned: bool,
        pinned: bool,
        parent: Option<String>,
        top_level_only: bool,
    },
    TaskShow {
        id: Option<String>,
        issue: Option<String>,
    },
    TaskSearch {
        query: String,
        week: Option<String>,
        status: Option<StatusFilter>,
        quadrant: Option<String>,
        tag: Option<String>,
    },
    TaskAdd {
        title: Option<String>,
        parse: Option<String>,
        quadrant: Option<String>,
        week: Option<String>,
        parent: Option<String>,
        due: Option<String>,
        remind: Option<String>,
        issue: Option<String>,
        tags: Vec<String>,
        links: Vec<String>,
        notes: Option<String>,
        pin: bool,
        dedupe_issue: bool,
        dry_run: bool,
    },
    TaskEdit {
        id: Option<String>,
        issue_selector: Option<String>,
        title: Option<String>,
        notes: Option<String>,
        append_notes: Option<String>,
        quadrant: Option<String>,
        week: Option<String>,
        issue: Option<Option<String>>,
        due: Option<Option<String>>,
        remind: Option<Option<String>>,
        add_tags: Vec<String>,
        remove_tags: Vec<String>,
        set_tags: Option<Vec<String>>,
        add_links: Vec<String>,
        remove_links: Vec<String>,
        dry_run: bool,
    },
    TaskDone {
        id: Option<String>,
        issue: Option<String>,
        dry_run: bool,
    },
    TaskReopen {
        id: Option<String>,
        issue: Option<String>,
        dry_run: bool,
    },
    TaskPin {
        id: Option<String>,
        issue: Option<String>,
        dry_run: bool,
    },
    TaskUnpin {
        id: Option<String>,
        issue: Option<String>,
        dry_run: bool,
    },
    TaskSchedule {
        id: Option<String>,
        issue: Option<String>,
        due: String,
        remind: Option<Option<String>>,
        dry_run: bool,
    },
    TaskMove {
        id: Option<String>,
        issue: Option<String>,
        quadrant: Option<String>,
        week: Option<String>,
        dry_run: bool,
    },
    TaskReparent {
        id: Option<String>,
        issue: Option<String>,
        parent: Option<String>,
        top_level: bool,
        dry_run: bool,
    },
    TaskDelete {
        id: Option<String>,
        issue: Option<String>,
        yes: bool,
        dry_run: bool,
    },
    ProgressAdd {
        id: Option<String>,
        issue: Option<String>,
        text: String,
        dry_run: bool,
    },
    ProgressList {
        id: Option<String>,
        issue: Option<String>,
    },
    NoteGet {
        week: Option<String>,
    },
    NoteAppend {
        week: Option<String>,
        text: String,
        dry_run: bool,
    },
    NoteSet {
        week: Option<String>,
        text: String,
        dry_run: bool,
    },
    Carry {
        from: Option<String>,
        ids: Vec<String>,
        to: Option<String>,
        yes: bool,
        dry_run: bool,
    },
    Export {
        week: Option<String>,
        format: ExportFormat,
    },
}

impl Command {
    pub fn is_mutating(&self) -> bool {
        match self {
            Self::Doctor
            | Self::TagList
            | Self::TaskList { .. }
            | Self::TaskShow { .. }
            | Self::TaskSearch { .. }
            | Self::ProgressList { .. }
            | Self::NoteGet { .. }
            | Self::Export { .. } => false,
            Self::TaskAdd { dry_run, .. }
            | Self::TaskEdit { dry_run, .. }
            | Self::TaskDone { dry_run, .. }
            | Self::TaskReopen { dry_run, .. }
            | Self::TaskPin { dry_run, .. }
            | Self::TaskUnpin { dry_run, .. }
            | Self::TaskSchedule { dry_run, .. }
            | Self::TaskMove { dry_run, .. }
            | Self::TaskReparent { dry_run, .. }
            | Self::TaskDelete { dry_run, .. }
            | Self::ProgressAdd { dry_run, .. }
            | Self::NoteAppend { dry_run, .. }
            | Self::NoteSet { dry_run, .. }
            | Self::Carry { dry_run, .. } => !dry_run,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionOutcome {
    pub mutated: bool,
    pub data: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub touched_week_note: Option<NaiveDate>,
}

pub fn quadrant_code(quadrant: usize) -> &'static str {
    match quadrant {
        0 => "q1",
        1 => "q2",
        2 => "q3",
        _ => "q4",
    }
}

pub fn quadrant_label(quadrant: usize) -> &'static str {
    match quadrant {
        0 => "紧急且重要",
        1 => "重要不紧急",
        2 => "紧急不重要",
        _ => "不紧急不重要",
    }
}

pub fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

pub fn parse_quadrant(raw: &str) -> Result<usize, OpError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "q1" | "1" | "ui" | "urgent-important" | "紧急且重要" => Ok(0),
        "q2" | "2" | "i" | "important" | "重要不紧急" => Ok(1),
        "q3" | "3" | "u" | "urgent" | "紧急不重要" => Ok(2),
        "q4" | "4" | "n" | "neither" | "不紧急不重要" => Ok(3),
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("无效象限 {other:?}，请使用 q1 / q2 / q3 / q4（或 1..4）"),
        )),
    }
}

pub fn parse_week(raw: &str, today: NaiveDate) -> Result<NaiveDate, OpError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let current = week_start(today);
    match trimmed.as_str() {
        "this" | "current" | "now" | "0" | "0w" | "+0w" | "-0w" => return Ok(current),
        "next" | "+1w" | "1w" => {
            return current
                .checked_add_days(Days::new(7))
                .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "周日期溢出"));
        }
        "prev" | "last" | "-1w" => {
            return current
                .checked_sub_days(Days::new(7))
                .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "周日期溢出"));
        }
        _ => {}
    }
    if let Some(num) = trimmed.strip_suffix('w')
        && let Ok(offset) = num.parse::<i64>()
    {
        let days = offset
            .checked_mul(7)
            .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, format!("周偏移量过大: {raw}")))?;
        let target = if days >= 0 {
            current.checked_add_days(Days::new(days as u64))
        } else {
            current.checked_sub_days(Days::new(days.unsigned_abs()))
        };
        return target.ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "周日期溢出"));
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d") {
        return Ok(week_start(date));
    }
    Err(OpError::new(
        ErrorCode::InvalidArgs,
        format!("无法解析周 {raw:?}，支持 this / next / prev / -1w / +2w / YYYY-MM-DD"),
    ))
}

pub fn parse_date_only(raw: &str, today: NaiveDate) -> Result<NaiveDate, OpError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "today" | "今天" => return Ok(today),
        "tomorrow" | "tmr" | "明天" => {
            return today
                .checked_add_days(Days::new(1))
                .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "日期溢出"));
        }
        "yesterday" | "昨天" => {
            return today
                .checked_sub_days(Days::new(1))
                .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "日期溢出"));
        }
        "this-week" | "本周" => {
            // Matching UI "本周" shortcut (Friday of current week)
            return week_start(today)
                .checked_add_days(Days::new(4))
                .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "日期溢出"));
        }
        _ => {}
    }
    if let Some(num) = trimmed.strip_suffix('d')
        && (num.starts_with('+') || num.starts_with('-'))
        && let Ok(offset) = num.parse::<i64>()
    {
        let target = if offset >= 0 {
            today.checked_add_days(Days::new(offset as u64))
        } else {
            today.checked_sub_days(Days::new(offset.unsigned_abs()))
        };
        return target.ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "日期溢出"));
    }
    if let Some(weekday) = parse_weekday(&trimmed) {
        let cur = today.weekday().num_days_from_monday() as i64;
        let dst = weekday as i64;
        let delta = if dst >= cur { dst - cur } else { 7 + dst - cur };
        return today
            .checked_add_days(Days::new(delta as u64))
            .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, "日期溢出"));
    }
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").map_err(|_| {
        OpError::new(
            ErrorCode::InvalidArgs,
            format!("无法解析日期 {raw:?}，支持 today / tomorrow / fri / +3d / YYYY-MM-DD"),
        )
    })
}

fn parse_weekday(s: &str) -> Option<u32> {
    match s {
        "mon" | "monday" | "周一" => Some(0),
        "tue" | "tues" | "tuesday" | "周二" => Some(1),
        "wed" | "wednesday" | "周三" => Some(2),
        "thu" | "thur" | "thursday" | "周四" => Some(3),
        "fri" | "friday" | "周五" => Some(4),
        "sat" | "saturday" | "周六" => Some(5),
        "sun" | "sunday" | "周日" => Some(6),
        _ => None,
    }
}

pub fn parse_local_datetime(
    raw: &str,
    today: NaiveDate,
    default_hour: u32,
    default_min: u32,
) -> Result<DateTime<Utc>, OpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OpError::new(ErrorCode::InvalidArgs, "日期时间不能为空"));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M"))
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S"))
    {
        return local_to_utc(naive);
    }
    // Natural date + optional HH:MM, e.g. "tomorrow 15:00" or "fri 18:30"
    let mut parts = trimmed.split_whitespace();
    if let Some(date_part) = parts.next() {
        let time_part = parts.next();
        if parts.next().is_none()
            && let Ok(date) = parse_date_only(date_part, today)
        {
            let time = if let Some(tp) = time_part {
                NaiveTime::parse_from_str(tp, "%H:%M")
                    .or_else(|_| NaiveTime::parse_from_str(tp, "%H:%M:%S"))
                    .map_err(|_| {
                        OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("时间格式无效 {tp:?}，应为 HH:MM"),
                        )
                    })?
            } else {
                NaiveTime::from_hms_opt(default_hour, default_min, 0)
                    .expect("default hour/min must be valid")
            };
            return local_to_utc(date.and_time(time));
        }
    }
    Err(OpError::new(
        ErrorCode::InvalidArgs,
        format!(
            "无法解析日期时间 {raw:?}，支持 today / tomorrow 15:00 / fri / YYYY-MM-DD / YYYY-MM-DD HH:MM / RFC3339"
        ),
    ))
}

fn local_to_utc(naive: NaiveDateTime) -> Result<DateTime<Utc>, OpError> {
    Local
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
        .ok_or_else(|| {
            OpError::new(
                ErrorCode::ValidationError,
                format!("本地时间 {naive} 不存在或存在夏令时歧义"),
            )
        })
}

fn format_local_dt(dt: Option<DateTime<Utc>>) -> Option<String> {
    dt.map(|value| value.with_timezone(&Local).to_rfc3339())
}

pub fn resolve_task_selector(
    doc: &Document,
    id: Option<&str>,
    issue: Option<&str>,
) -> Result<String, OpError> {
    match (id, issue) {
        (Some(id_sel), _) => resolve_task_id(doc, id_sel),
        (None, Some(issue_sel)) => resolve_task_by_issue(doc, issue_sel),
        (None, None) => Err(OpError::new(
            ErrorCode::InvalidArgs,
            "请提供任务 ID（支持前 6~8 位短 ID）或 --issue 工单号",
        )),
    }
}

pub fn resolve_task_id(doc: &Document, selector: &str) -> Result<String, OpError> {
    let needle = selector.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Err(OpError::new(ErrorCode::InvalidArgs, "任务 ID 不能为空"));
    }
    if let Some(task) = doc
        .tasks
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(&needle))
    {
        return Ok(task.id.clone());
    }
    let matches: Vec<&Task> = doc
        .tasks
        .iter()
        .filter(|t| t.id.to_ascii_lowercase().starts_with(&needle))
        .collect();
    match matches.len() {
        0 => Err(OpError::new(
            ErrorCode::NotFound,
            format!("未找到匹配 ID {selector:?} 的任务"),
        )),
        1 => Ok(matches[0].id.clone()),
        _ => {
            let candidates: Vec<Value> = matches
                .iter()
                .take(10)
                .map(|t| {
                    json!({
                        "id": t.id,
                        "shortId": short_id(&t.id),
                        "title": t.title,
                        "weekStart": t.week_start.to_string(),
                    })
                })
                .collect();
            Err(OpError::with_details(
                ErrorCode::AmbiguousId,
                format!(
                    "短 ID {selector:?} 匹配到 {} 条任务，请提供更长前缀",
                    matches.len()
                ),
                json!({ "candidates": candidates }),
            ))
        }
    }
}

pub fn resolve_task_by_issue(doc: &Document, issue: &str) -> Result<String, OpError> {
    let needle = issue.trim();
    if needle.is_empty() {
        return Err(OpError::new(ErrorCode::InvalidArgs, "工单号不能为空"));
    }
    let matches: Vec<&Task> = doc
        .tasks
        .iter()
        .filter(|t| {
            t.issue_key
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case(needle))
        })
        .collect();
    match matches.len() {
        0 => Err(OpError::new(
            ErrorCode::NotFound,
            format!("未找到工单号为 {needle:?} 的任务"),
        )),
        1 => Ok(matches[0].id.clone()),
        _ => {
            let open: Vec<&Task> = matches.iter().copied().filter(|t| !t.completed).collect();
            if open.len() == 1 {
                return Ok(open[0].id.clone());
            }
            let candidates: Vec<Value> = matches
                .iter()
                .take(10)
                .map(|t| {
                    json!({
                        "id": t.id,
                        "shortId": short_id(&t.id),
                        "title": t.title,
                        "completed": t.completed,
                        "weekStart": t.week_start.to_string(),
                    })
                })
                .collect();
            Err(OpError::with_details(
                ErrorCode::AmbiguousId,
                format!(
                    "工单号 {needle:?} 匹配到 {} 条任务，请改用具体任务 ID",
                    matches.len()
                ),
                json!({ "candidates": candidates }),
            ))
        }
    }
}

pub fn resolve_tag_id(doc: &Document, selector: &str) -> Result<String, OpError> {
    let needle = selector.trim();
    if needle.is_empty() {
        return Err(OpError::new(ErrorCode::InvalidArgs, "标签不能为空"));
    }
    if let Some(tag) = doc.tags.iter().find(|t| t.id.eq_ignore_ascii_case(needle)) {
        return Ok(tag.id.clone());
    }
    if let Some(tag) = doc
        .tags
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(needle))
    {
        return Ok(tag.id.clone());
    }
    let prefix_matches: Vec<_> = doc
        .tags
        .iter()
        .filter(|t| {
            t.id.to_ascii_lowercase()
                .starts_with(&needle.to_ascii_lowercase())
        })
        .collect();
    if prefix_matches.len() == 1 {
        return Ok(prefix_matches[0].id.clone());
    }
    let available: Vec<String> = doc.tags.iter().map(|t| t.name.clone()).collect();
    Err(OpError::with_details(
        ErrorCode::NotFound,
        format!("未找到标签 {needle:?}"),
        json!({ "availableTags": available }),
    ))
}

fn check_editor_field_conflict(
    ctx: &LiveContext,
    task_id: &str,
    mutating_fields: &[&str],
) -> Result<(), OpError> {
    if ctx.open_editor_task_id.as_deref() != Some(task_id) {
        return Ok(());
    }
    let conflicts: Vec<&str> = mutating_fields
        .iter()
        .copied()
        .filter(|field| ctx.open_editor_dirty_fields.iter().any(|d| d == field))
        .collect();
    if !conflicts.is_empty() {
        return Err(OpError::with_details(
            ErrorCode::DraftConflict,
            format!(
                "任务 {} 正在「肆」编辑窗口中修改字段 [{}]，已拒绝覆盖以保护未保存草稿",
                short_id(task_id),
                conflicts.join(", ")
            ),
            json!({
                "taskId": task_id,
                "conflictingFields": conflicts,
            }),
        ));
    }
    Ok(())
}

fn check_note_draft_conflict(ctx: &LiveContext, week: NaiveDate) -> Result<(), OpError> {
    if ctx.active_note_week == Some(week) && ctx.note_has_unsaved_draft {
        return Err(OpError::with_details(
            ErrorCode::DraftConflict,
            format!("周笔记 ({week}) 正在「肆」界面中编辑或转换中，已拒绝覆盖以保护未保存草稿"),
            json!({ "weekStart": week.to_string() }),
        ));
    }
    Ok(())
}

fn collect_subtree(doc: &Document, root_id: &str) -> Vec<String> {
    let mut visited = HashSet::new();
    let mut stack = vec![root_id.to_string()];
    let mut result = Vec::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        result.push(id.clone());
        for child in doc.children(&id) {
            stack.push(child.id.clone());
        }
    }
    result
}

fn tag_name_map(doc: &Document) -> HashMap<&str, &str> {
    doc.tags
        .iter()
        .map(|t| (t.id.as_str(), t.name.as_str()))
        .collect()
}

fn task_summary_json(doc: &Document, task: &Task, tags: &HashMap<&str, &str>) -> Value {
    let children = doc.children(&task.id);
    let child_done = children.iter().filter(|c| c.completed).count();
    let tag_names: Vec<&str> = task
        .tags
        .iter()
        .filter_map(|id| tags.get(id.as_str()).copied())
        .collect();
    let notes_preview = task
        .notes
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.chars().count() > 80 {
                format!("{}…", trimmed.chars().take(80).collect::<String>())
            } else {
                trimmed.to_string()
            }
        });
    let latest_progress = task.latest_progress_note().map(|p| {
        json!({
            "id": p.id,
            "text": p.text,
            "createdAt": format_local_dt(Some(p.created_at)),
        })
    });
    json!({
        "id": task.id,
        "shortId": short_id(&task.id),
        "title": task.title,
        "quadrant": quadrant_code(task.quadrant()),
        "quadrantIndex": task.quadrant(),
        "quadrantLabel": quadrant_label(task.quadrant()),
        "completed": task.completed,
        "completedAt": format_local_dt(task.completed_at),
        "dueDate": format_local_dt(task.due_date),
        "remindAt": format_local_dt(task.remind_at),
        "weekStart": task.week_start.to_string(),
        "parentId": task.parent_id,
        "issueKey": task.issue_key,
        "tags": tag_names,
        "tagIds": task.tags,
        "links": task.links,
        "pinned": doc.pinned_task_ids.contains(&task.id),
        "notesPreview": notes_preview,
        "latestProgress": latest_progress,
        "progressCount": task.progress_notes.len(),
        "childCount": children.len(),
        "childDoneCount": child_done,
        "hasRichContent": task.rich_content.is_some(),
    })
}

fn task_tree_json(
    doc: &Document,
    task: &Task,
    tags: &HashMap<&str, &str>,
    visiting: &mut HashSet<String>,
) -> Value {
    let mut base = task_summary_json(doc, task, tags);
    let mut progress: Vec<&ProgressNote> = task.progress_notes.iter().collect();
    progress.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    let progress_json: Vec<Value> = progress
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "shortId": short_id(&p.id),
                "text": p.text,
                "createdAt": format_local_dt(Some(p.created_at)),
            })
        })
        .collect();
    let children_json: Vec<Value> = if visiting.insert(task.id.clone()) {
        let out = doc
            .children(&task.id)
            .into_iter()
            .map(|child| task_tree_json(doc, child, tags, visiting))
            .collect();
        visiting.remove(&task.id);
        out
    } else {
        Vec::new()
    };
    if let Some(obj) = base.as_object_mut() {
        obj.insert("notes".into(), json!(task.notes));
        obj.insert(
            "createdAt".into(),
            json!(format_local_dt(Some(task.created_at))),
        );
        obj.insert("sortOrder".into(), json!(task.sort_order));
        obj.insert("progressNotes".into(), Value::Array(progress_json));
        obj.insert("children".into(), Value::Array(children_json));
    }
    base
}

fn preview_carry_action(doc: &Document, source_id: &str) -> Option<Value> {
    let source = doc.task(source_id)?;
    if source.completed {
        return None;
    }
    let children = doc.children(source_id);
    let unfinished_children = children.iter().filter(|c| !c.completed).count();
    let action = if children.is_empty() {
        "move"
    } else if unfinished_children > 0 {
        "copy_parent_and_move_unfinished_children"
    } else {
        "mark_parent_completed"
    };
    Some(json!({
        "id": source.id,
        "shortId": short_id(&source.id),
        "title": source.title,
        "fromWeek": source.week_start.to_string(),
        "action": action,
        "childCount": children.len(),
        "unfinishedChildCount": unfinished_children,
    }))
}

/// Executes a command against `doc`. If `dry_run` is requested on a mutating
/// command, the mutation runs on a clone and `doc` is left untouched.
pub fn execute_command(
    doc: &mut Document,
    cmd: &Command,
    ctx: &LiveContext,
    today: NaiveDate,
) -> Result<ExecutionOutcome, OpError> {
    match cmd {
        Command::Doctor => {
            let open_tasks = doc.tasks.iter().filter(|t| !t.completed).count();
            let completed_tasks = doc.tasks.len() - open_tasks;
            let rich_tasks = doc
                .tasks
                .iter()
                .filter(|t| t.rich_content.is_some())
                .count();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "appRunning": ctx.app_pid.is_some(),
                    "appPid": ctx.app_pid,
                    "appVersion": ctx.app_version,
                    "dataPath": ctx.data_path,
                    "socketPath": ctx.socket_path,
                    "backupExists": ctx.backup_exists,
                    "schemaVersion": doc.schema_version,
                    "language": doc.settings.language,
                    "islandEnabled": doc.settings.island_enabled,
                    "counts": {
                        "tasks": doc.tasks.len(),
                        "openTasks": open_tasks,
                        "completedTasks": completed_tasks,
                        "pinnedTasks": doc.pinned_task_ids.len(),
                        "tags": doc.tags.len(),
                        "weekNotes": doc.week_notes.len(),
                        "richContentTasks": rich_tasks,
                    },
                    "liveDraft": {
                        "openEditorTaskId": ctx.open_editor_task_id,
                        "openEditorDirtyFields": ctx.open_editor_dirty_fields,
                        "richSessionCount": ctx.rich_session_task_ids.len(),
                        "activeNoteWeek": ctx.active_note_week.map(|w| w.to_string()),
                        "noteHasUnsavedDraft": ctx.note_has_unsaved_draft,
                    }
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TagList => {
            let mut tags = doc.tags.clone();
            tags.sort_by(|a, b| {
                a.sort_order
                    .total_cmp(&b.sort_order)
                    .then_with(|| a.name.cmp(&b.name))
            });
            let items: Vec<Value> = tags
                .iter()
                .map(|tag| {
                    let total = doc
                        .tasks
                        .iter()
                        .filter(|t| t.tags.contains(&tag.id))
                        .count();
                    let open = doc
                        .tasks
                        .iter()
                        .filter(|t| !t.completed && t.tags.contains(&tag.id))
                        .count();
                    json!({
                        "id": tag.id,
                        "shortId": short_id(&tag.id),
                        "name": tag.name,
                        "colorHex": tag.color_hex,
                        "taskCount": total,
                        "openTaskCount": open,
                    })
                })
                .collect();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "count": items.len(),
                    "tags": items,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskList {
            week,
            status,
            quadrant,
            tag,
            due,
            overdue,
            unplanned,
            pinned,
            parent,
            top_level_only,
        } => {
            let week_filter = match week.as_deref() {
                None => None,
                Some(raw) if raw.eq_ignore_ascii_case("all") => None,
                Some(raw) => Some(parse_week(raw, today)?),
            };
            let quadrant_filter = match quadrant.as_deref() {
                None => None,
                Some(raw) => Some(parse_quadrant(raw)?),
            };
            let tag_filter = match tag.as_deref() {
                None => None,
                Some(raw) => Some(resolve_tag_id(doc, raw)?),
            };
            let due_filter = match due.as_deref() {
                None => None,
                Some(raw) => Some(parse_date_only(raw, today)?),
            };
            let parent_filter = match parent.as_deref() {
                None => None,
                Some(raw) => Some(resolve_task_id(doc, raw)?),
            };
            let effective_status = if *overdue || *unplanned {
                status.unwrap_or(StatusFilter::Open)
            } else {
                status.unwrap_or(StatusFilter::All)
            };

            let tags = tag_name_map(doc);
            let mut matched: Vec<&Task> = doc
                .tasks
                .iter()
                .filter(|t| {
                    if let Some(w) = week_filter
                        && week_start(t.week_start) != w
                    {
                        return false;
                    }
                    match effective_status {
                        StatusFilter::Open if t.completed => return false,
                        StatusFilter::Done if !t.completed => return false,
                        _ => {}
                    }
                    if let Some(q) = quadrant_filter
                        && t.quadrant() != q
                    {
                        return false;
                    }
                    if let Some(ref tid) = tag_filter
                        && !t.tags.contains(tid)
                    {
                        return false;
                    }
                    if let Some(d) = due_filter {
                        let task_date = t.due_date.map(|dt| dt.with_timezone(&Local).date_naive());
                        if task_date != Some(d) {
                            return false;
                        }
                    }
                    if *overdue {
                        let Some(due_dt) = t.due_date else {
                            return false;
                        };
                        if t.completed || due_dt.with_timezone(&Local).date_naive() >= today {
                            return false;
                        }
                    }
                    if *unplanned && (t.completed || t.due_date.is_some()) {
                        return false;
                    }
                    if *pinned && !doc.pinned_task_ids.contains(&t.id) {
                        return false;
                    }
                    if let Some(ref pid) = parent_filter
                        && t.parent_id.as_deref() != Some(pid.as_str())
                    {
                        return false;
                    }
                    if *top_level_only && t.parent_id.is_some() {
                        return false;
                    }
                    true
                })
                .collect();

            matched.sort_by(|a, b| {
                a.completed
                    .cmp(&b.completed)
                    .then_with(|| a.quadrant().cmp(&b.quadrant()))
                    .then_with(|| a.due_date.cmp(&b.due_date))
                    .then_with(|| a.sort_order.total_cmp(&b.sort_order))
                    .then_with(|| a.id.cmp(&b.id))
            });

            let tasks: Vec<Value> = matched
                .iter()
                .map(|t| task_summary_json(doc, t, &tags))
                .collect();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "weekStart": week_filter.map(|w| w.to_string()),
                    "count": tasks.len(),
                    "tasks": tasks,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskShow { id, issue } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let task = doc
                .task(&target_id)
                .ok_or_else(|| OpError::new(ErrorCode::NotFound, "任务不存在"))?;
            let tags = tag_name_map(doc);
            let mut visiting = HashSet::new();
            let tree = task_tree_json(doc, task, &tags, &mut visiting);
            let parent = task
                .parent_id
                .as_deref()
                .and_then(|pid| doc.task(pid))
                .map(|p| {
                    json!({
                        "id": p.id,
                        "shortId": short_id(&p.id),
                        "title": p.title,
                        "completed": p.completed,
                    })
                });
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "task": tree,
                    "parent": parent,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskSearch {
            query,
            week,
            status,
            quadrant,
            tag,
        } => {
            let needle = query.trim().to_ascii_lowercase();
            if needle.is_empty() {
                return Err(OpError::new(ErrorCode::InvalidArgs, "搜索关键词不能为空"));
            }
            let week_filter = match week.as_deref() {
                None => None,
                Some(raw) if raw.eq_ignore_ascii_case("all") => None,
                Some(raw) => Some(parse_week(raw, today)?),
            };
            let quadrant_filter = match quadrant.as_deref() {
                None => None,
                Some(raw) => Some(parse_quadrant(raw)?),
            };
            let tag_filter = match tag.as_deref() {
                None => None,
                Some(raw) => Some(resolve_tag_id(doc, raw)?),
            };
            let status_filter = status.unwrap_or(StatusFilter::All);
            let tags = tag_name_map(doc);
            let mut matched: Vec<&Task> = doc
                .tasks
                .iter()
                .filter(|t| {
                    if let Some(w) = week_filter
                        && week_start(t.week_start) != w
                    {
                        return false;
                    }
                    match status_filter {
                        StatusFilter::Open if t.completed => return false,
                        StatusFilter::Done if !t.completed => return false,
                        _ => {}
                    }
                    if let Some(q) = quadrant_filter
                        && t.quadrant() != q
                    {
                        return false;
                    }
                    if let Some(ref tid) = tag_filter
                        && !t.tags.contains(tid)
                    {
                        return false;
                    }
                    t.title.to_ascii_lowercase().contains(&needle)
                        || t.notes.to_ascii_lowercase().contains(&needle)
                        || t.issue_key
                            .as_deref()
                            .is_some_and(|k| k.to_ascii_lowercase().contains(&needle))
                        || t.links
                            .iter()
                            .any(|l| l.to_ascii_lowercase().contains(&needle))
                        || t.progress_notes
                            .iter()
                            .any(|p| p.text.to_ascii_lowercase().contains(&needle))
                })
                .collect();
            matched.sort_by(|a, b| {
                a.completed
                    .cmp(&b.completed)
                    .then_with(|| b.week_start.cmp(&a.week_start))
                    .then_with(|| a.sort_order.total_cmp(&b.sort_order))
            });
            let tasks: Vec<Value> = matched
                .iter()
                .map(|t| task_summary_json(doc, t, &tags))
                .collect();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "query": query,
                    "count": tasks.len(),
                    "tasks": tasks,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskAdd {
            title,
            parse,
            quadrant,
            week,
            parent,
            due,
            remind,
            issue,
            tags,
            links,
            notes,
            pin,
            dedupe_issue,
            dry_run,
        } => {
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };

            let parsed = parse
                .as_deref()
                .map(|raw| target_doc.settings.parse_input(raw));
            let final_title = title
                .clone()
                .or_else(|| parsed.as_ref().map(|p| p.title.clone()))
                .unwrap_or_default()
                .trim()
                .to_string();
            let final_issue = issue
                .clone()
                .or_else(|| parsed.as_ref().and_then(|p| p.issue_key.clone()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let mut final_links = parsed.as_ref().map(|p| p.links.clone()).unwrap_or_default();
            for link in links {
                let l = link.trim();
                if !l.is_empty() && !final_links.iter().any(|existing| existing == l) {
                    final_links.push(l.to_string());
                }
            }
            if final_title.is_empty() && final_issue.is_none() {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    "请提供任务标题，或通过 --parse 提供可解析文本",
                ));
            }

            if *dedupe_issue
                && let Some(ref issue_key) = final_issue
                && let Some(existing) = target_doc.tasks.iter().find(|t| {
                    !t.completed
                        && t.issue_key
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case(issue_key))
                })
            {
                let tag_map = tag_name_map(target_doc);
                return Ok(ExecutionOutcome {
                    mutated: false,
                    data: json!({
                        "created": false,
                        "deduplicated": true,
                        "dryRun": *dry_run,
                        "task": task_summary_json(target_doc, existing, &tag_map),
                    }),
                    warnings: vec![format!(
                        "已存在相同工单号 {issue_key} 的未完成任务，跳过重复创建"
                    )],
                    touched_week_note: None,
                });
            }

            let due_dt = match due.as_deref() {
                Some(raw) => Some(parse_local_datetime(raw, today, 18, 30)?),
                None => None,
            };
            let remind_dt = match remind.as_deref() {
                Some(raw) => Some(parse_local_datetime(raw, today, 9, 0)?),
                None => None,
            };

            let mut resolved_tags = Vec::new();
            let mut warnings = Vec::new();
            if let Some(parsed_tag) = parsed.as_ref().and_then(|p| p.tag_name.as_deref()) {
                match resolve_tag_id(target_doc, parsed_tag) {
                    Ok(tid) => resolved_tags.push(tid),
                    Err(_) => {
                        warnings.push(format!("解析规则建议的标签 {parsed_tag:?} 不存在，已忽略"))
                    }
                }
            }
            for t in tags {
                let tid = resolve_tag_id(target_doc, t)?;
                if !resolved_tags.contains(&tid) {
                    resolved_tags.push(tid);
                }
            }

            let new_id = if let Some(parent_sel) = parent.as_deref() {
                let parent_id = resolve_task_id(target_doc, parent_sel)?;
                let id = target_doc
                    .add_subtask(&final_title, &parent_id)
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
                if let Some(q_raw) = quadrant.as_deref() {
                    let (u, i) = quadrant_flags(parse_quadrant(q_raw)?);
                    if let Some(t) = target_doc.task_mut(&id) {
                        t.urgent = u;
                        t.important = i;
                    }
                }
                if !resolved_tags.is_empty()
                    && let Some(t) = target_doc.task_mut(&id)
                {
                    for tid in resolved_tags {
                        if !t.tags.contains(&tid) {
                            t.tags.push(tid);
                        }
                    }
                }
                id
            } else {
                let q = match quadrant.as_deref() {
                    Some(raw) => parse_quadrant(raw)?,
                    None => 3, // default q4 matching Task::default()
                };
                let target_week = match week.as_deref() {
                    Some(raw) => parse_week(raw, today)?,
                    None => due_dt
                        .map(|dt| week_start(dt.with_timezone(&Local).date_naive()))
                        .unwrap_or_else(|| week_start(today)),
                };
                let id = target_doc.add_task(&final_title, target_week, q);
                if let Some(t) = target_doc.task_mut(&id) {
                    t.tags = resolved_tags;
                }
                id
            };

            if let Some(task) = target_doc.task_mut(&new_id) {
                task.issue_key = final_issue;
                task.links = final_links;
                if let Some(n) = notes {
                    task.notes = n.clone();
                }
                if let Some(dt) = due_dt {
                    task.due_date = Some(dt);
                }
                if let Some(dt) = remind_dt {
                    task.remind_at = Some(dt);
                }
            }
            if *pin {
                target_doc
                    .toggle_pin(&new_id)
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            target_doc
                .validate()
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;

            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&new_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "created": !dry_run,
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings,
                touched_week_note: None,
            })
        }

        Command::TaskEdit {
            id,
            issue_selector,
            title,
            notes,
            append_notes,
            quadrant,
            week,
            issue,
            due,
            remind,
            add_tags,
            remove_tags,
            set_tags,
            add_links,
            remove_links,
            dry_run,
        } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue_selector.as_deref())?;
            let mut touched = Vec::new();
            if title.is_some() {
                touched.push("title");
            }
            if notes.is_some() || append_notes.is_some() {
                touched.push("notes");
            }
            if week.is_some() {
                touched.push("week");
            }
            if issue.is_some() {
                touched.push("issue");
            }
            if due.is_some() {
                touched.push("due");
            }
            if remind.is_some() {
                touched.push("reminder");
            }
            if !add_links.is_empty() || !remove_links.is_empty() {
                touched.push("links");
            }
            check_editor_field_conflict(ctx, &target_id, &touched)?;

            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };

            let parsed_q = match quadrant.as_deref() {
                Some(raw) => Some(parse_quadrant(raw)?),
                None => None,
            };
            let parsed_week = match week.as_deref() {
                Some(raw) => Some(parse_week(raw, today)?),
                None => None,
            };
            let parsed_due = match due {
                None => None,
                Some(None) => Some(None),
                Some(Some(raw)) => Some(Some(parse_local_datetime(raw, today, 18, 30)?)),
            };
            let parsed_remind = match remind {
                None => None,
                Some(None) => Some(None),
                Some(Some(raw)) => Some(Some(parse_local_datetime(raw, today, 9, 0)?)),
            };

            let resolved_set_tags = match set_tags {
                Some(list) => {
                    let mut out = Vec::new();
                    for t in list {
                        let tid = resolve_tag_id(target_doc, t)?;
                        if !out.contains(&tid) {
                            out.push(tid);
                        }
                    }
                    Some(out)
                }
                None => None,
            };
            let mut resolved_add_tags = Vec::new();
            for t in add_tags {
                resolved_add_tags.push(resolve_tag_id(target_doc, t)?);
            }
            let mut resolved_remove_tags = Vec::new();
            for t in remove_tags {
                resolved_remove_tags.push(resolve_tag_id(target_doc, t)?);
            }

            if let Some(w) = parsed_week {
                let q = parsed_q.unwrap_or_else(|| target_doc.task(&target_id).unwrap().quadrant());
                target_doc.move_task(&target_id, w, q);
            } else if let Some(q) = parsed_q {
                let (u, i) = quadrant_flags(q);
                if let Some(task) = target_doc.task_mut(&target_id) {
                    task.urgent = u;
                    task.important = i;
                }
            }

            if let Some(task) = target_doc.task_mut(&target_id) {
                if let Some(t) = title {
                    task.title = t.clone();
                }
                if let Some(n) = notes {
                    task.notes = n.clone();
                }
                if let Some(extra) = append_notes {
                    if !task.notes.is_empty() && !task.notes.ends_with('\n') {
                        task.notes.push('\n');
                    }
                    task.notes.push_str(extra);
                }
                if let Some(iss) = issue {
                    task.issue_key = iss
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                }
                if let Some(d) = parsed_due {
                    task.due_date = d;
                }
                if let Some(r) = parsed_remind {
                    task.remind_at = r;
                }
                if let Some(tags) = resolved_set_tags {
                    task.tags = tags;
                }
                for tid in resolved_add_tags {
                    if !task.tags.contains(&tid) {
                        task.tags.push(tid);
                    }
                }
                for tid in resolved_remove_tags {
                    task.tags.retain(|existing| existing != &tid);
                }
                for link in add_links {
                    let l = link.trim();
                    if !l.is_empty() && !task.links.iter().any(|existing| existing == l) {
                        task.links.push(l.to_string());
                    }
                }
                for link in remove_links {
                    let l = link.trim();
                    task.links.retain(|existing| existing != l);
                }
            }
            target_doc
                .validate()
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;

            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskDone { id, issue, dry_run } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let already_done = doc.task(&target_id).is_some_and(|t| t.completed);
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            if !already_done {
                target_doc.toggle_complete(&target_id);
            }
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run && !already_done,
                data: json!({
                    "changed": !already_done,
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskReopen { id, issue, dry_run } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let already_open = doc.task(&target_id).is_some_and(|t| !t.completed);
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            if !already_open {
                target_doc.toggle_complete(&target_id);
            }
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run && !already_open,
                data: json!({
                    "changed": !already_open,
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskPin { id, issue, dry_run } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let already_pinned = doc.pinned_task_ids.contains(&target_id);
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            if !already_pinned {
                target_doc
                    .toggle_pin(&target_id)
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run && !already_pinned,
                data: json!({
                    "changed": !already_pinned,
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskUnpin { id, issue, dry_run } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let was_pinned = doc.pinned_task_ids.contains(&target_id);
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            if was_pinned {
                target_doc
                    .toggle_pin(&target_id)
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run && was_pinned,
                data: json!({
                    "changed": was_pinned,
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskSchedule {
            id,
            issue,
            due,
            remind,
            dry_run,
        } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let mut fields = vec!["due", "week"];
            if remind.is_some() {
                fields.push("reminder");
            }
            check_editor_field_conflict(ctx, &target_id, &fields)?;

            let due_dt = parse_local_datetime(due, today, 18, 30)?;
            let remind_val = match remind {
                None => None,
                Some(None) => Some(None),
                Some(Some(raw)) => Some(Some(parse_local_datetime(raw, today, 9, 0)?)),
            };
            let target_date = due_dt.with_timezone(&Local).date_naive();

            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            target_doc.schedule(&target_id, target_date);
            if let Some(task) = target_doc.task_mut(&target_id) {
                task.due_date = Some(due_dt);
                if let Some(rem) = remind_val {
                    task.remind_at = rem;
                }
            }
            target_doc
                .validate()
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskMove {
            id,
            issue,
            quadrant,
            week,
            dry_run,
        } => {
            if quadrant.is_none() && week.is_none() {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    "请至少指定 --quadrant 或 --week 之一",
                ));
            }
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            if week.is_some() {
                check_editor_field_conflict(ctx, &target_id, &["week"])?;
            }
            let current = doc.task(&target_id).unwrap();
            let q = match quadrant.as_deref() {
                Some(raw) => parse_quadrant(raw)?,
                None => current.quadrant(),
            };
            let w = match week.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => current.week_start,
            };
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            target_doc.move_task(&target_id, w, q);
            target_doc
                .validate()
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskReparent {
            id,
            issue,
            parent,
            top_level,
            dry_run,
        } => {
            if parent.is_none() && !top_level {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    "请指定 --parent <id> 或 --top-level",
                ));
            }
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let new_parent = if *top_level {
                None
            } else {
                Some(resolve_task_id(doc, parent.as_deref().unwrap())?)
            };
            check_editor_field_conflict(ctx, &target_id, &["week"])?;
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            target_doc
                .reparent(&target_id, new_parent.as_deref())
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            target_doc
                .validate()
                .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            let tag_map = tag_name_map(target_doc);
            let summary =
                task_summary_json(target_doc, target_doc.task(&target_id).unwrap(), &tag_map);
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "dryRun": *dry_run,
                    "task": summary,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::TaskDelete {
            id,
            issue,
            yes,
            dry_run,
        } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let subtree = collect_subtree(doc, &target_id);
            for sid in &subtree {
                if ctx.rich_session_task_ids.iter().any(|r| r == sid) {
                    return Err(OpError::with_details(
                        ErrorCode::DraftConflict,
                        format!(
                            "任务 {} 正在原生富文本编辑器中打开，无法删除",
                            short_id(sid)
                        ),
                        json!({ "taskId": sid }),
                    ));
                }
                if ctx.open_editor_task_id.as_deref() == Some(sid.as_str())
                    && !ctx.open_editor_dirty_fields.is_empty()
                {
                    return Err(OpError::with_details(
                        ErrorCode::DraftConflict,
                        format!(
                            "任务 {} 正在「肆」弹窗中有未保存草稿，已拒绝删除",
                            short_id(sid)
                        ),
                        json!({ "taskId": sid, "dirtyFields": ctx.open_editor_dirty_fields }),
                    ));
                }
            }
            let preview: Vec<Value> = subtree
                .iter()
                .filter_map(|sid| doc.task(sid))
                .map(|t| {
                    json!({
                        "id": t.id,
                        "shortId": short_id(&t.id),
                        "title": t.title,
                        "hasRichContent": t.rich_content.is_some(),
                    })
                })
                .collect();

            if !dry_run && !yes {
                return Err(OpError::with_details(
                    ErrorCode::ConfirmationRequired,
                    format!(
                        "删除操作将移除 {} 条任务（含子任务），请先确认后追加 --yes 执行（或用 --dry-run 预览）",
                        preview.len()
                    ),
                    json!({
                        "wouldDeleteCount": preview.len(),
                        "tasks": preview,
                    }),
                ));
            }
            if !dry_run {
                doc.delete_task(&target_id);
                doc.validate()
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "deleted": !dry_run,
                    "dryRun": *dry_run,
                    "count": preview.len(),
                    "tasks": preview,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::ProgressAdd {
            id,
            issue,
            text,
            dry_run,
        } => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(OpError::new(ErrorCode::InvalidArgs, "进展内容不能为空"));
            }
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let note = ProgressNote {
                text: trimmed.to_string(),
                ..ProgressNote::default()
            };
            let note_json = json!({
                "id": note.id,
                "shortId": short_id(&note.id),
                "text": note.text,
                "createdAt": format_local_dt(Some(note.created_at)),
            });
            if !dry_run {
                if let Some(task) = doc.task_mut(&target_id) {
                    task.progress_notes.push(note);
                }
                doc.validate()
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "taskId": target_id,
                    "shortTaskId": short_id(&target_id),
                    "dryRun": *dry_run,
                    "progress": note_json,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::ProgressList { id, issue } => {
            let target_id = resolve_task_selector(doc, id.as_deref(), issue.as_deref())?;
            let task = doc.task(&target_id).unwrap();
            let mut items: Vec<&ProgressNote> = task.progress_notes.iter().collect();
            items.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            let progress: Vec<Value> = items
                .into_iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "shortId": short_id(&p.id),
                        "text": p.text,
                        "createdAt": format_local_dt(Some(p.created_at)),
                    })
                })
                .collect();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "taskId": task.id,
                    "shortTaskId": short_id(&task.id),
                    "title": task.title,
                    "count": progress.len(),
                    "progressNotes": progress,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::NoteGet { week } => {
            let target_week = match week.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => week_start(today),
            };
            let note = doc
                .week_notes
                .iter()
                .find(|n| week_start(n.week_start) == target_week);
            let source = note
                .map(|n| n.editable_text().to_string())
                .unwrap_or_default();
            let attachment_count = note
                .and_then(|n| n.markdown.as_ref())
                .map(|m| m.attachments.len())
                .unwrap_or(0);
            let has_rich = note.and_then(|n| n.rich_content.as_ref()).is_some();
            Ok(ExecutionOutcome {
                mutated: false,
                data: json!({
                    "weekStart": target_week.to_string(),
                    "exists": note.is_some(),
                    "markdown": source,
                    "attachmentCount": attachment_count,
                    "hasRichContent": has_rich,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::NoteAppend {
            week,
            text,
            dry_run,
        } => {
            let target_week = match week.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => week_start(today),
            };
            check_note_draft_conflict(ctx, target_week)?;
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };

            let existing_source = target_doc
                .week_notes
                .iter()
                .find(|n| week_start(n.week_start) == target_week)
                .map(|n| n.editable_text().to_string())
                .unwrap_or_default();
            let new_source = if existing_source.is_empty() {
                text.clone()
            } else if existing_source.ends_with('\n') {
                format!("{existing_source}\n{text}")
            } else {
                format!("{existing_source}\n\n{text}")
            };
            write_week_note_markdown(target_doc, target_week, new_source.clone())?;
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "weekStart": target_week.to_string(),
                    "dryRun": *dry_run,
                    "length": new_source.len(),
                    "markdown": new_source,
                }),
                warnings: Vec::new(),
                touched_week_note: if *dry_run { None } else { Some(target_week) },
            })
        }

        Command::NoteSet {
            week,
            text,
            dry_run,
        } => {
            let target_week = match week.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => week_start(today),
            };
            check_note_draft_conflict(ctx, target_week)?;
            let mut working = if *dry_run {
                doc.clone()
            } else {
                Document::default()
            };
            let target_doc: &mut Document = if *dry_run { &mut working } else { doc };
            write_week_note_markdown(target_doc, target_week, text.clone())?;
            Ok(ExecutionOutcome {
                mutated: !dry_run,
                data: json!({
                    "weekStart": target_week.to_string(),
                    "dryRun": *dry_run,
                    "length": text.len(),
                    "markdown": text,
                }),
                warnings: Vec::new(),
                touched_week_note: if *dry_run { None } else { Some(target_week) },
            })
        }

        Command::Carry {
            from,
            ids,
            to,
            yes,
            dry_run,
        } => {
            if from.is_none() && ids.is_empty() {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    "请指定 --from <week> 或 --ids <id1,id2,...>",
                ));
            }
            let target_week = match to.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => week_start(today),
            };
            let selected_ids: Vec<String> = if !ids.is_empty() {
                let mut resolved = Vec::new();
                for raw in ids {
                    resolved.push(resolve_task_id(doc, raw)?);
                }
                resolved
            } else {
                let from_week = parse_week(from.as_deref().unwrap(), today)?;
                if from_week >= target_week {
                    return Err(OpError::new(
                        ErrorCode::ValidationError,
                        format!("源周 ({from_week}) 必须早于目标周 ({target_week})"),
                    ));
                }
                doc.tasks
                    .iter()
                    .filter(|t| {
                        t.parent_id.is_none()
                            && !t.completed
                            && week_start(t.week_start) == from_week
                    })
                    .map(|t| t.id.clone())
                    .collect()
            };

            let plan: Vec<Value> = selected_ids
                .iter()
                .filter_map(|sid| preview_carry_action(doc, sid))
                .collect();

            // Check draft conflict for any task being carried
            for sid in &selected_ids {
                check_editor_field_conflict(ctx, sid, &["week", "due", "reminder"])?;
            }

            let is_bulk = from.is_some() || plan.len() > 1;
            if !dry_run && is_bulk && !plan.is_empty() && !yes {
                return Err(OpError::with_details(
                    ErrorCode::ConfirmationRequired,
                    format!(
                        "批量结转将影响 {} 条任务到 {}，请先确认后追加 --yes 执行（或用 --dry-run 预览）",
                        plan.len(),
                        target_week
                    ),
                    json!({
                        "toWeek": target_week.to_string(),
                        "count": plan.len(),
                        "plan": plan,
                    }),
                ));
            }

            if !dry_run && !selected_ids.is_empty() {
                doc.carry_selected(&selected_ids, target_week);
                doc.validate()
                    .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))?;
            }
            Ok(ExecutionOutcome {
                mutated: !dry_run && !plan.is_empty(),
                data: json!({
                    "toWeek": target_week.to_string(),
                    "dryRun": *dry_run,
                    "count": plan.len(),
                    "plan": plan,
                }),
                warnings: Vec::new(),
                touched_week_note: None,
            })
        }

        Command::Export { week, format } => {
            let target_week = match week.as_deref() {
                Some(raw) => parse_week(raw, today)?,
                None => week_start(today),
            };
            match format {
                ExportFormat::Markdown => {
                    let md = export::markdown(doc, target_week);
                    Ok(ExecutionOutcome {
                        mutated: false,
                        data: json!({
                            "weekStart": target_week.to_string(),
                            "format": "markdown",
                            "markdown": md,
                        }),
                        warnings: Vec::new(),
                        touched_week_note: None,
                    })
                }
                ExportFormat::AiBrief => {
                    let tags = tag_name_map(doc);
                    let mut top: Vec<&Task> = doc
                        .tasks
                        .iter()
                        .filter(|t| {
                            t.parent_id.is_none() && week_start(t.week_start) == target_week
                        })
                        .collect();
                    top.sort_by(|a, b| {
                        a.quadrant()
                            .cmp(&b.quadrant())
                            .then_with(|| a.sort_order.total_cmp(&b.sort_order))
                    });
                    let total_top = top.len();
                    let done_top = top.iter().filter(|t| t.completed).count();
                    let mut visiting = HashSet::new();
                    let trees: Vec<Value> = top
                        .into_iter()
                        .map(|t| task_tree_json(doc, t, &tags, &mut visiting))
                        .collect();
                    let week_note = doc
                        .week_notes
                        .iter()
                        .find(|n| week_start(n.week_start) == target_week)
                        .map(|n| n.editable_text().to_string())
                        .unwrap_or_default();
                    let md = export::markdown(doc, target_week);
                    Ok(ExecutionOutcome {
                        mutated: false,
                        data: json!({
                            "weekStart": target_week.to_string(),
                            "format": "ai-brief",
                            "stats": {
                                "topLevelTotal": total_top,
                                "topLevelCompleted": done_top,
                            },
                            "tasks": trees,
                            "weekNote": week_note,
                            "markdown": md,
                        }),
                        warnings: Vec::new(),
                        touched_week_note: None,
                    })
                }
            }
        }
    }
}

fn write_week_note_markdown(
    doc: &mut Document,
    week: NaiveDate,
    source: String,
) -> Result<(), OpError> {
    doc.schema_version = SCHEMA_VERSION;
    if let Some(existing) = doc
        .week_notes
        .iter_mut()
        .find(|n| week_start(n.week_start) == week)
    {
        if existing.markdown.is_none()
            && (!existing.text.is_empty() || existing.rich_content.is_some())
        {
            let original = existing.clone();
            if !doc.archived_week_notes.contains(&original) {
                doc.archived_week_notes.push(original);
            }
        }
        let attachments = existing
            .markdown
            .as_ref()
            .map(|m| m.attachments.clone())
            .unwrap_or_default();
        existing.markdown = Some(MarkdownNote {
            source,
            attachments,
        });
    } else {
        doc.week_notes.push(WeekNote {
            week_start: week,
            text: String::new(),
            rich_content: None,
            markdown: Some(MarkdownNote {
                source,
                attachments: Vec::new(),
            }),
        });
    }
    doc.validate()
        .map_err(|e| OpError::new(ErrorCode::ValidationError, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{NoteAttachment, Tag};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn seed_doc() -> Document {
        let mut doc = Document::default();
        doc.tags.push(Tag {
            id: "tag-ones".into(),
            name: "ONES".into(),
            color_hex: "#2f6fd6".into(),
            sort_order: 0.0,
        });
        doc
    }

    #[test]
    fn parses_natural_weeks_and_quadrants() {
        let today = d(2027, 1, 1); // Friday, week starts 2026-12-28
        assert_eq!(parse_week("this", today).unwrap(), d(2026, 12, 28));
        assert_eq!(parse_week("next", today).unwrap(), d(2027, 1, 4));
        assert_eq!(parse_week("-1w", today).unwrap(), d(2026, 12, 21));
        assert_eq!(parse_week("2027-01-07", today).unwrap(), d(2027, 1, 4));
        assert_eq!(parse_quadrant("q1").unwrap(), 0);
        assert_eq!(parse_quadrant("2").unwrap(), 1);
        assert_eq!(parse_quadrant("q3").unwrap(), 2);
        assert_eq!(parse_quadrant("q4").unwrap(), 3);
        assert!(parse_quadrant("q9").is_err());
    }

    #[test]
    fn add_dedupe_and_preserve_rich_content_on_edit() {
        let today = d(2027, 1, 1);
        let mut doc = seed_doc();
        let ctx = LiveContext::default();

        let add = execute_command(
            &mut doc,
            &Command::TaskAdd {
                title: None,
                parse: Some("ONES-101 修复同步超时 https://example.com/101".into()),
                quadrant: Some("q1".into()),
                week: None,
                parent: None,
                due: Some("tomorrow 18:30".into()),
                remind: Some("tomorrow 18:00".into()),
                issue: None,
                tags: vec!["ONES".into()],
                links: vec![],
                notes: Some("初版备注".into()),
                pin: true,
                dedupe_issue: true,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(add.mutated);
        let id = add.data["task"]["id"].as_str().unwrap().to_string();
        assert_eq!(add.data["task"]["issueKey"], "ONES-101");
        assert_eq!(add.data["task"]["pinned"], true);

        // Dedupe skips duplicate open issue
        let dup = execute_command(
            &mut doc,
            &Command::TaskAdd {
                title: Some("重复任务".into()),
                parse: None,
                quadrant: Some("q1".into()),
                week: None,
                parent: None,
                due: None,
                remind: None,
                issue: Some("ONES-101".into()),
                tags: vec![],
                links: vec![],
                notes: None,
                pin: false,
                dedupe_issue: true,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(!dup.mutated);
        assert_eq!(dup.data["deduplicated"], true);
        assert_eq!(doc.tasks.len(), 1);

        // Attach RTFD rich_content and ensure TaskEdit keeps it verbatim
        doc.task_mut(&id).unwrap().rich_content = Some("UlRGRF9QQVlMT0FE".into());
        let short = id[..8].to_string();
        execute_command(
            &mut doc,
            &Command::TaskEdit {
                id: Some(short),
                issue_selector: None,
                title: Some("更新后的标题".into()),
                notes: None,
                append_notes: Some("补充一行".into()),
                quadrant: None,
                week: None,
                issue: None,
                due: None,
                remind: None,
                add_tags: vec![],
                remove_tags: vec![],
                set_tags: None,
                add_links: vec!["https://example.com/pr/2".into()],
                remove_links: vec![],
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        let edited = doc.task(&id).unwrap();
        assert_eq!(edited.rich_content.as_deref(), Some("UlRGRF9QQVlMT0FE"));
        assert_eq!(edited.title, "更新后的标题");
        assert!(edited.notes.contains("初版备注\n补充一行"));
    }

    #[test]
    fn draft_conflict_blocks_dirty_field_but_allows_pristine_and_progress() {
        let today = d(2027, 1, 1);
        let mut doc = seed_doc();
        let id = doc.add_task("原任务", d(2026, 12, 28), 0);
        let ctx = LiveContext {
            open_editor_task_id: Some(id.clone()),
            open_editor_dirty_fields: vec!["title".into(), "notes".into()],
            ..LiveContext::default()
        };

        // Editing dirty title fails with DraftConflict
        let err = execute_command(
            &mut doc,
            &Command::TaskEdit {
                id: Some(id.clone()),
                issue_selector: None,
                title: Some("冲突修改".into()),
                notes: None,
                append_notes: None,
                quadrant: None,
                week: None,
                issue: None,
                due: None,
                remind: None,
                add_tags: vec![],
                remove_tags: vec![],
                set_tags: None,
                add_links: vec![],
                remove_links: vec![],
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::DraftConflict);

        // Adding progress note or scheduling pristine due date succeeds!
        let ok_prog = execute_command(
            &mut doc,
            &Command::ProgressAdd {
                id: Some(id.clone()),
                issue: None,
                text: "不冲突的进展记录".into(),
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(ok_prog.mutated);

        let ok_sched = execute_command(
            &mut doc,
            &Command::TaskSchedule {
                id: Some(id.clone()),
                issue: None,
                due: "today 18:30".into(),
                remind: None,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(ok_sched.mutated);
    }

    #[test]
    fn tiered_safety_requires_yes_for_delete_and_bulk_carry() {
        let today = d(2027, 1, 1);
        let mut doc = seed_doc();
        let prev_week = d(2026, 12, 21);
        let id1 = doc.add_task("上周任务 1", prev_week, 0);
        let _id2 = doc.add_task("上周任务 2", prev_week, 1);
        let ctx = LiveContext::default();

        // Delete without --yes fails with ConfirmationRequired
        let err = execute_command(
            &mut doc,
            &Command::TaskDelete {
                id: Some(id1.clone()),
                issue: None,
                yes: false,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ConfirmationRequired);
        assert_eq!(doc.tasks.len(), 2);

        // Bulk carry without --yes fails with ConfirmationRequired
        let carry_err = execute_command(
            &mut doc,
            &Command::Carry {
                from: Some("-1w".into()),
                ids: vec![],
                to: Some("this".into()),
                yes: false,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap_err();
        assert_eq!(carry_err.code, ErrorCode::ConfirmationRequired);

        // Carry with --dry-run succeeds without mutating
        let preview = execute_command(
            &mut doc,
            &Command::Carry {
                from: Some("-1w".into()),
                ids: vec![],
                to: Some("this".into()),
                yes: false,
                dry_run: true,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(!preview.mutated);
        assert_eq!(preview.data["count"], 2);

        // Carry with --yes mutates
        let applied = execute_command(
            &mut doc,
            &Command::Carry {
                from: Some("-1w".into()),
                ids: vec![],
                to: Some("this".into()),
                yes: true,
                dry_run: false,
            },
            &ctx,
            today,
        )
        .unwrap();
        assert!(applied.mutated);
        assert!(doc.tasks.iter().all(|t| t.week_start == d(2026, 12, 28)));
    }

    #[test]
    fn note_append_preserves_attachments_and_respects_draft_conflict() {
        let today = d(2027, 1, 1);
        let week = d(2026, 12, 28);
        let mut doc = seed_doc();
        doc.schema_version = SCHEMA_VERSION;
        doc.week_notes.push(WeekNote {
            week_start: week,
            text: "legacy text".into(),
            rich_content: Some("legacy_rtfd".into()),
            markdown: Some(MarkdownNote {
                source: "# 本周记录".into(),
                attachments: vec![NoteAttachment {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: "img.png".into(),
                    mime_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                }],
            }),
        });

        // Unsaved draft blocks write
        let conflict_ctx = LiveContext {
            active_note_week: Some(week),
            note_has_unsaved_draft: true,
            ..LiveContext::default()
        };
        let err = execute_command(
            &mut doc,
            &Command::NoteAppend {
                week: Some("this".into()),
                text: "- 新增进展".into(),
                dry_run: false,
            },
            &conflict_ctx,
            today,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::DraftConflict);

        // Clean state appends and preserves attachments + legacy fields
        let ok = execute_command(
            &mut doc,
            &Command::NoteAppend {
                week: Some("this".into()),
                text: "- 新增进展".into(),
                dry_run: false,
            },
            &LiveContext::default(),
            today,
        )
        .unwrap();
        assert!(ok.mutated);
        assert_eq!(ok.touched_week_note, Some(week));
        let note = &doc.week_notes[0];
        assert_eq!(note.text, "legacy text");
        assert_eq!(note.rich_content.as_deref(), Some("legacy_rtfd"));
        assert_eq!(note.markdown.as_ref().unwrap().attachments.len(), 1);
        assert!(
            note.markdown
                .as_ref()
                .unwrap()
                .source
                .contains("# 本周记录\n\n- 新增进展")
        );
    }
}
