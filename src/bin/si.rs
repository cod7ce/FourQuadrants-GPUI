//! `si` — Command-line & AI Agent interface for 肆 · ONES (FourQuadrants-GPUI).
//!
//! Routes commands to the live `肆 · ONES` GUI process over a `0600` Unix Domain
//! Socket (`ipc.sock`) when running, and automatically falls back to direct
//! `Store` persistence (with file lock, `.bak` backup and validation) when the
//! GUI is closed or an isolated `--data <path>` store is requested.

use four_quadrants::cli_ops::{
    Command, ErrorCode, ExportFormat, LiveContext, OpError, StatusFilter, execute_command,
};
use four_quadrants::ipc::{self, IpcResponse};
use four_quadrants::model;
use four_quadrants::store::{Store, default_data_path};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EMBEDDED_SKILL_MD: &str = include_str!("../../docs/skills/si/SKILL.md");

#[derive(Clone, Debug, Default)]
struct GlobalOpts {
    json: Option<bool>,
    data: Option<PathBuf>,
    offline: bool,
}

enum ParsedCli {
    Help(String),
    Version,
    Setup(SetupOpts),
    Command(Box<Command>),
}

impl ParsedCli {
    fn cmd(command: Command) -> Self {
        Self::Command(Box::new(command))
    }
}

#[derive(Clone, Debug, Default)]
struct SetupOpts {
    link_bin: bool,
    bin_dir: Option<PathBuf>,
    install_skill: bool,
    skill_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let (global, remaining) = match extract_global_opts(&raw_args) {
        Ok(res) => res,
        Err(err) => {
            let json_mode = raw_args.iter().any(|a| a == "--json");
            emit_error(&err, "cli", json_mode);
            return ExitCode::from(err.code.exit_code() as u8);
        }
    };
    let json_mode = global.json.unwrap_or_else(|| !io::stdout().is_terminal());

    let parsed = match parse_command(&remaining) {
        Ok(p) => p,
        Err(err) => {
            emit_error(&err, "cli", json_mode);
            return ExitCode::from(err.code.exit_code() as u8);
        }
    };

    match parsed {
        ParsedCli::Help(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        ParsedCli::Version => {
            if json_mode {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "data": { "name": "si", "version": env!("CARGO_PKG_VERSION") }
                    })
                );
            } else {
                println!("si {}", env!("CARGO_PKG_VERSION"));
            }
            ExitCode::SUCCESS
        }
        ParsedCli::Setup(opts) => match run_setup(&opts) {
            Ok(data) => {
                if json_mode {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "ok": true,
                            "mode": "setup",
                            "data": data,
                        }))
                        .unwrap()
                    );
                } else {
                    print_setup_human(&data);
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                emit_error(&err, "setup", json_mode);
                ExitCode::from(err.code.exit_code() as u8)
            }
        },
        ParsedCli::Command(cmd) => run_domain_command(&global, &cmd, json_mode),
    }
}

fn run_domain_command(global: &GlobalOpts, cmd: &Command, json_mode: bool) -> ExitCode {
    let data_path = match &global.data {
        Some(path) => path.clone(),
        None => match default_data_path() {
            Ok(path) => path,
            Err(err) => {
                let op_err = OpError::new(ErrorCode::IoError, format!("{err:#}"));
                emit_error(&op_err, "direct", json_mode);
                return ExitCode::from(op_err.code.exit_code() as u8);
            }
        },
    };
    let sock_path = ipc::socket_path_for(&data_path);

    if !global.offline {
        match ipc::try_send(&sock_path, cmd) {
            Ok(Some(resp)) => {
                return finish_response(cmd, resp, "ipc", json_mode);
            }
            Ok(None) => {
                // Live app is not running for this store -> fall back to offline direct Store.
            }
            Err(err) => {
                let op_err = OpError::new(ErrorCode::IoError, format!("IPC 通信失败: {err:#}"));
                emit_error(&op_err, "ipc", json_mode);
                return ExitCode::from(op_err.code.exit_code() as u8);
            }
        }
    }

    // Offline direct Store fallback
    let (store, mut doc) = if global.data.is_some() || data_path.exists() {
        let store = Store::at(data_path.clone());
        match store.load() {
            Ok(doc) => (store, doc),
            Err(err) => {
                let op_err = OpError::new(ErrorCode::IoError, format!("{err:#}"));
                emit_error(&op_err, "direct", json_mode);
                return ExitCode::from(op_err.code.exit_code() as u8);
            }
        }
    } else {
        match Store::open_default() {
            Ok(pair) => pair,
            Err(err) => {
                let op_err = OpError::new(ErrorCode::IoError, format!("{err:#}"));
                emit_error(&op_err, "direct", json_mode);
                return ExitCode::from(op_err.code.exit_code() as u8);
            }
        }
    };

    let ctx = LiveContext {
        app_pid: None,
        app_version: None,
        data_path: Some(store.path.display().to_string()),
        socket_path: Some(sock_path.display().to_string()),
        backup_exists: Some(store.backup_path().exists()),
        ..LiveContext::default()
    };

    match execute_command(&mut doc, cmd, &ctx, model::today()) {
        Ok(outcome) => {
            if outcome.mutated
                && let Err(err) = store.save(&doc)
            {
                let op_err = OpError::new(ErrorCode::IoError, format!("{err:#}"));
                emit_error(&op_err, "direct", json_mode);
                return ExitCode::from(op_err.code.exit_code() as u8);
            }
            let resp = IpcResponse::ok(outcome.data, outcome.warnings);
            finish_response(cmd, resp, "direct", json_mode)
        }
        Err(err) => {
            let resp = IpcResponse::err(err);
            finish_response(cmd, resp, "direct", json_mode)
        }
    }
}

fn finish_response(cmd: &Command, resp: IpcResponse, mode: &str, json_mode: bool) -> ExitCode {
    if resp.ok {
        let data = resp.data.unwrap_or(Value::Null);
        if json_mode {
            let mut env = json!({
                "ok": true,
                "mode": mode,
                "data": data,
            });
            if !resp.warnings.is_empty()
                && let Some(obj) = env.as_object_mut()
            {
                obj.insert("warnings".into(), json!(resp.warnings));
            }
            println!("{}", serde_json::to_string_pretty(&env).unwrap());
        } else {
            for w in &resp.warnings {
                eprintln!("warning: {w}");
            }
            print_human(cmd, &data, mode);
        }
        ExitCode::SUCCESS
    } else {
        let err = resp
            .error
            .unwrap_or_else(|| OpError::new(ErrorCode::IoError, "未知错误"));
        emit_error(&err, mode, json_mode);
        ExitCode::from(err.code.exit_code() as u8)
    }
}

fn emit_error(err: &OpError, mode: &str, json_mode: bool) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": false,
                "mode": mode,
                "error": err,
            }))
            .unwrap()
        );
    } else {
        eprintln!("error [{:?}]: {}", err.code, err.message);
        if let Some(details) = &err.details {
            eprintln!("{}", serde_json::to_string_pretty(details).unwrap());
        }
    }
}

// ---------------------------------------------------------------------------
// Global & subcommand argument parsing (zero external deps)
// ---------------------------------------------------------------------------

fn extract_global_opts(args: &[String]) -> Result<(GlobalOpts, Vec<String>), OpError> {
    let mut opts = GlobalOpts::default();
    let mut rest = Vec::new();
    let mut i = 0;
    let mut passthrough = false;
    while i < args.len() {
        let arg = &args[i];
        if passthrough {
            rest.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                passthrough = true;
                rest.push(arg.clone());
            }
            "--json" => opts.json = Some(true),
            "--plain" => opts.json = Some(false),
            "--offline" => opts.offline = true,
            "--data" => {
                let val = args.get(i + 1).ok_or_else(|| {
                    OpError::new(ErrorCode::InvalidArgs, "--data 需要指定 JSON 文件路径")
                })?;
                opts.data = Some(PathBuf::from(val));
                i += 1;
            }
            _ => rest.push(arg.clone()),
        }
        i += 1;
    }
    Ok((opts, rest))
}

fn parse_command(args: &[String]) -> Result<ParsedCli, OpError> {
    if args.is_empty() {
        return Ok(ParsedCli::Help(root_help()));
    }
    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(ParsedCli::Help(root_help())),
        "-V" | "--version" | "version" => Ok(ParsedCli::Version),
        "doctor" | "status" => {
            if has_help(&args[1..]) {
                return Ok(ParsedCli::Help(
                    "用法: si doctor [--json]\n检查「肆 · ONES」运行态、IPC Socket、数据统计与草稿状态。\n"
                        .into(),
                ));
            }
            ensure_no_extra(&args[1..])?;
            Ok(ParsedCli::cmd(Command::Doctor))
        }
        "tags" => {
            if has_help(&args[1..]) {
                return Ok(ParsedCli::Help(
                    "用法: si tags [--json]\n列出所有标签与任务统计。\n".into(),
                ));
            }
            ensure_no_extra(&args[1..])?;
            Ok(ParsedCli::cmd(Command::TagList))
        }
        "tag" => parse_tag(&args[1..]),
        "task" | "t" => parse_task(&args[1..]),
        "progress" | "p" => parse_progress(&args[1..]),
        "note" | "n" => parse_note(&args[1..]),
        "carry" => parse_carry(&args[1..]),
        "export" => parse_export(&args[1..]),
        "setup" => parse_setup(&args[1..]),
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("未知子命令 {other:?}，运行 `si --help` 查看帮助"),
        )),
    }
}

fn looks_like_flag(arg: &str) -> bool {
    arg.starts_with("--")
        || (arg.starts_with('-') && arg.len() == 2 && arg.as_bytes()[1].is_ascii_alphabetic())
}

fn has_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "-h" || a == "--help")
}

fn ensure_no_extra(args: &[String]) -> Result<(), OpError> {
    if let Some(first) = args.first() {
        return Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("多余的参数 {first:?}"),
        ));
    }
    Ok(())
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, OpError> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| OpError::new(ErrorCode::InvalidArgs, format!("参数 {flag} 缺少取值")))
}

fn parse_status_filter(raw: &str) -> Result<StatusFilter, OpError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" | "todo" | "unfinished" => Ok(StatusFilter::Open),
        "done" | "completed" => Ok(StatusFilter::Done),
        "all" => Ok(StatusFilter::All),
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("无效状态筛选 {other:?}，支持 open / done / all"),
        )),
    }
}

fn parse_tag(args: &[String]) -> Result<ParsedCli, OpError> {
    if args.is_empty() || has_help(args) {
        return Ok(ParsedCli::Help(
            "用法: si tag list [--json]\n列出所有标签及其任务数量。\n".into(),
        ));
    }
    match args[0].as_str() {
        "list" | "ls" => {
            ensure_no_extra(&args[1..])?;
            Ok(ParsedCli::cmd(Command::TagList))
        }
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("未知 tag 子命令 {other:?}，支持 list"),
        )),
    }
}

fn parse_task(args: &[String]) -> Result<ParsedCli, OpError> {
    if args.is_empty() || (args.len() == 1 && has_help(args)) {
        return Ok(ParsedCli::Help(task_help()));
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "list" | "ls" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task list [--week this|next|prev|-1w|YYYY-MM-DD|all] [--status open|done|all] [--quadrant q1..q4] [--tag <name>] [--due today|tomorrow|YYYY-MM-DD] [--overdue] [--unplanned] [--pinned] [--parent <id>] [--top-level]\n".into(),
                ));
            }
            let mut week = None;
            let mut status = None;
            let mut quadrant = None;
            let mut tag = None;
            let mut due = None;
            let mut overdue = false;
            let mut unplanned = false;
            let mut pinned = false;
            let mut parent = None;
            let mut top_level_only = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--status" | "-s" => {
                        status = Some(parse_status_filter(&next_val(rest, &mut i, "--status")?)?)
                    }
                    "--quadrant" | "-q" => quadrant = Some(next_val(rest, &mut i, "--quadrant")?),
                    "--tag" | "-t" => tag = Some(next_val(rest, &mut i, "--tag")?),
                    "--due" | "-d" => due = Some(next_val(rest, &mut i, "--due")?),
                    "--overdue" => overdue = true,
                    "--unplanned" => unplanned = true,
                    "--pinned" => pinned = true,
                    "--parent" => parent = Some(next_val(rest, &mut i, "--parent")?),
                    "--top-level" => top_level_only = true,
                    other => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task list 不支持参数 {other:?}"),
                        ));
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::TaskList {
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
            }))
        }

        "show" | "get" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task show [<id>] [--issue <key>]\n查看任务完整详情、进展记录与子任务树。\n"
                        .into(),
                ));
            }
            let (id, issue) = parse_id_or_issue(rest, "task show")?;
            Ok(ParsedCli::cmd(Command::TaskShow { id, issue }))
        }

        "search" | "find" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task search <query> [--week ...] [--status open|done|all] [--quadrant q1..q4] [--tag <name>]\n".into(),
                ));
            }
            let mut query_parts = Vec::new();
            let mut week = None;
            let mut status = None;
            let mut quadrant = None;
            let mut tag = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--status" | "-s" => {
                        status = Some(parse_status_filter(&next_val(rest, &mut i, "--status")?)?)
                    }
                    "--quadrant" | "-q" => quadrant = Some(next_val(rest, &mut i, "--quadrant")?),
                    "--tag" | "-t" => tag = Some(next_val(rest, &mut i, "--tag")?),
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task search 不支持参数 {other:?}"),
                        ));
                    }
                    other => query_parts.push(other.to_string()),
                }
                i += 1;
            }
            if query_parts.is_empty() {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    "task search 需要提供搜索关键词",
                ));
            }
            Ok(ParsedCli::cmd(Command::TaskSearch {
                query: query_parts.join(" "),
                week,
                status,
                quadrant,
                tag,
            }))
        }

        "add" | "new" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task add [<title>] [--parse <raw>] [--quadrant q1..q4] [--week <week>] [--parent <id>] [--due <dt>] [--remind <dt>] [--issue <key>] [--tag <name>]... [--link <url>]... [--notes <text>] [--pin] [--dedupe-issue] [--dry-run]\n".into(),
                ));
            }
            let mut title_parts = Vec::new();
            let mut parse = None;
            let mut quadrant = None;
            let mut week = None;
            let mut parent = None;
            let mut due = None;
            let mut remind = None;
            let mut issue = None;
            let mut tags = Vec::new();
            let mut links = Vec::new();
            let mut notes = None;
            let mut pin = false;
            let mut dedupe_issue = false;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--parse" => parse = Some(next_val(rest, &mut i, "--parse")?),
                    "--quadrant" | "-q" => quadrant = Some(next_val(rest, &mut i, "--quadrant")?),
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--parent" | "-p" => parent = Some(next_val(rest, &mut i, "--parent")?),
                    "--due" | "-d" => due = Some(next_val(rest, &mut i, "--due")?),
                    "--remind" | "-r" => remind = Some(next_val(rest, &mut i, "--remind")?),
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--tag" | "-t" => tags.push(next_val(rest, &mut i, "--tag")?),
                    "--link" | "-l" => links.push(next_val(rest, &mut i, "--link")?),
                    "--notes" => notes = Some(next_val(rest, &mut i, "--notes")?),
                    "--pin" => pin = true,
                    "--dedupe-issue" => dedupe_issue = true,
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task add 不支持参数 {other:?}"),
                        ));
                    }
                    other => title_parts.push(other.to_string()),
                }
                i += 1;
            }
            let title = if title_parts.is_empty() {
                None
            } else {
                Some(title_parts.join(" "))
            };
            Ok(ParsedCli::cmd(Command::TaskAdd {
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
            }))
        }

        "edit" | "update" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task edit [<id>] [--by-issue <key>] [--title <text>] [--notes <text>] [--append-notes <text>] [--quadrant q1..q4] [--week <week>] [--issue <key> | --clear-issue] [--due <dt> | --clear-due] [--remind <dt> | --clear-remind] [--add-tag <name>]... [--remove-tag <name>]... [--set-tags <a,b>] [--add-link <url>]... [--remove-link <url>]... [--dry-run]\n".into(),
                ));
            }
            let mut id = None;
            let mut issue_selector = None;
            let mut title = None;
            let mut notes = None;
            let mut append_notes = None;
            let mut quadrant = None;
            let mut week = None;
            let mut issue = None;
            let mut due = None;
            let mut remind = None;
            let mut add_tags = Vec::new();
            let mut remove_tags = Vec::new();
            let mut set_tags = None;
            let mut add_links = Vec::new();
            let mut remove_links = Vec::new();
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--by-issue" => issue_selector = Some(next_val(rest, &mut i, "--by-issue")?),
                    "--title" => title = Some(next_val(rest, &mut i, "--title")?),
                    "--notes" => notes = Some(next_val(rest, &mut i, "--notes")?),
                    "--append-notes" => {
                        append_notes = Some(next_val(rest, &mut i, "--append-notes")?)
                    }
                    "--quadrant" | "-q" => quadrant = Some(next_val(rest, &mut i, "--quadrant")?),
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--issue" => issue = Some(Some(next_val(rest, &mut i, "--issue")?)),
                    "--clear-issue" => issue = Some(None),
                    "--due" | "-d" => due = Some(Some(next_val(rest, &mut i, "--due")?)),
                    "--clear-due" => due = Some(None),
                    "--remind" | "-r" => remind = Some(Some(next_val(rest, &mut i, "--remind")?)),
                    "--clear-remind" => remind = Some(None),
                    "--add-tag" => add_tags.push(next_val(rest, &mut i, "--add-tag")?),
                    "--remove-tag" => remove_tags.push(next_val(rest, &mut i, "--remove-tag")?),
                    "--set-tags" => {
                        let raw = next_val(rest, &mut i, "--set-tags")?;
                        let list = raw
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        set_tags = Some(list);
                    }
                    "--add-link" => add_links.push(next_val(rest, &mut i, "--add-link")?),
                    "--remove-link" => remove_links.push(next_val(rest, &mut i, "--remove-link")?),
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task edit 不支持参数 {other:?}"),
                        ));
                    }
                    other => {
                        if id.is_none() {
                            id = Some(other.to_string());
                        } else {
                            return Err(OpError::new(
                                ErrorCode::InvalidArgs,
                                format!("多余的位置参数 {other:?}"),
                            ));
                        }
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::TaskEdit {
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
            }))
        }

        "done" | "complete" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task done [<id>] [--issue <key>] [--dry-run]\n".into(),
                ));
            }
            let (id, issue, dry_run) = parse_id_issue_dry(rest, "task done")?;
            Ok(ParsedCli::cmd(Command::TaskDone { id, issue, dry_run }))
        }

        "reopen" | "undone" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task reopen [<id>] [--issue <key>] [--dry-run]\n".into(),
                ));
            }
            let (id, issue, dry_run) = parse_id_issue_dry(rest, "task reopen")?;
            Ok(ParsedCli::cmd(Command::TaskReopen { id, issue, dry_run }))
        }

        "pin" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task pin [<id>] [--issue <key>] [--dry-run]\n".into(),
                ));
            }
            let (id, issue, dry_run) = parse_id_issue_dry(rest, "task pin")?;
            Ok(ParsedCli::cmd(Command::TaskPin { id, issue, dry_run }))
        }

        "unpin" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task unpin [<id>] [--issue <key>] [--dry-run]\n".into(),
                ));
            }
            let (id, issue, dry_run) = parse_id_issue_dry(rest, "task unpin")?;
            Ok(ParsedCli::cmd(Command::TaskUnpin { id, issue, dry_run }))
        }

        "schedule" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task schedule [<id>] <due> [--issue <key>] [--remind <dt> | --clear-remind] [--dry-run]\n".into(),
                ));
            }
            let mut positionals = Vec::new();
            let mut issue = None;
            let mut remind = None;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--remind" | "-r" => remind = Some(Some(next_val(rest, &mut i, "--remind")?)),
                    "--clear-remind" => remind = Some(None),
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task schedule 不支持参数 {other:?}"),
                        ));
                    }
                    other => positionals.push(other.to_string()),
                }
                i += 1;
            }
            let (id, due) = if issue.is_some() {
                if positionals.is_empty() {
                    return Err(OpError::new(
                        ErrorCode::InvalidArgs,
                        "task schedule 需要提供目标日期/时间（如 today 或 \"2027-01-03 18:30\"）",
                    ));
                }
                (None, positionals.join(" "))
            } else {
                if positionals.len() < 2 {
                    return Err(OpError::new(
                        ErrorCode::InvalidArgs,
                        "用法: si task schedule <id> <due>",
                    ));
                }
                (Some(positionals[0].clone()), positionals[1..].join(" "))
            };
            Ok(ParsedCli::cmd(Command::TaskSchedule {
                id,
                issue,
                due,
                remind,
                dry_run,
            }))
        }

        "move" | "mv" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task move [<id>] [--issue <key>] [--quadrant q1..q4] [--week <week>] [--dry-run]\n".into(),
                ));
            }
            let mut id = None;
            let mut issue = None;
            let mut quadrant = None;
            let mut week = None;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--quadrant" | "-q" => quadrant = Some(next_val(rest, &mut i, "--quadrant")?),
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task move 不支持参数 {other:?}"),
                        ));
                    }
                    other => {
                        if id.is_none() {
                            id = Some(other.to_string());
                        } else {
                            return Err(OpError::new(
                                ErrorCode::InvalidArgs,
                                format!("多余参数 {other:?}"),
                            ));
                        }
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::TaskMove {
                id,
                issue,
                quadrant,
                week,
                dry_run,
            }))
        }

        "reparent" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task reparent [<id>] [--issue <key>] (--parent <parent-id> | --top-level) [--dry-run]\n".into(),
                ));
            }
            let mut id = None;
            let mut issue = None;
            let mut parent = None;
            let mut top_level = false;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--parent" | "-p" => parent = Some(next_val(rest, &mut i, "--parent")?),
                    "--top-level" => top_level = true,
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task reparent 不支持参数 {other:?}"),
                        ));
                    }
                    other => {
                        if id.is_none() {
                            id = Some(other.to_string());
                        } else {
                            return Err(OpError::new(
                                ErrorCode::InvalidArgs,
                                format!("多余参数 {other:?}"),
                            ));
                        }
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::TaskReparent {
                id,
                issue,
                parent,
                top_level,
                dry_run,
            }))
        }

        "delete" | "rm" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si task delete [<id>] [--issue <key>] [--yes] [--dry-run]\n删除任务及其子任务树（默认需 --yes 确认，建议先 --dry-run 预览）。\n".into(),
                ));
            }
            let mut id = None;
            let mut issue = None;
            let mut yes = false;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--yes" | "-y" => yes = true,
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("task delete 不支持参数 {other:?}"),
                        ));
                    }
                    other => {
                        if id.is_none() {
                            id = Some(other.to_string());
                        } else {
                            return Err(OpError::new(
                                ErrorCode::InvalidArgs,
                                format!("多余参数 {other:?}"),
                            ));
                        }
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::TaskDelete {
                id,
                issue,
                yes,
                dry_run,
            }))
        }

        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("未知 task 子命令 {other:?}，运行 `si task --help` 查看帮助"),
        )),
    }
}

fn parse_id_or_issue(
    args: &[String],
    cmd_name: &str,
) -> Result<(Option<String>, Option<String>), OpError> {
    let mut id = None;
    let mut issue = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--issue" => issue = Some(next_val(args, &mut i, "--issue")?),
            other if looks_like_flag(other) => {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("{cmd_name} 不支持参数 {other:?}"),
                ));
            }
            other => {
                if id.is_none() {
                    id = Some(other.to_string());
                } else {
                    return Err(OpError::new(
                        ErrorCode::InvalidArgs,
                        format!("多余参数 {other:?}"),
                    ));
                }
            }
        }
        i += 1;
    }
    Ok((id, issue))
}

fn parse_id_issue_dry(
    args: &[String],
    cmd_name: &str,
) -> Result<(Option<String>, Option<String>, bool), OpError> {
    let mut id = None;
    let mut issue = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--issue" => issue = Some(next_val(args, &mut i, "--issue")?),
            "--dry-run" => dry_run = true,
            other if looks_like_flag(other) => {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("{cmd_name} 不支持参数 {other:?}"),
                ));
            }
            other => {
                if id.is_none() {
                    id = Some(other.to_string());
                } else {
                    return Err(OpError::new(
                        ErrorCode::InvalidArgs,
                        format!("多余参数 {other:?}"),
                    ));
                }
            }
        }
        i += 1;
    }
    Ok((id, issue, dry_run))
}

fn parse_progress(args: &[String]) -> Result<ParsedCli, OpError> {
    if args.is_empty() || (args.len() == 1 && has_help(args)) {
        return Ok(ParsedCli::Help(
            "用法:\n  si progress add [<id>] <text> [--issue <key>] [--dry-run]\n  si progress list [<id>] [--issue <key>]\n".into(),
        ));
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "add" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si progress add [<id>] <text> [--issue <key>] [--dry-run]\n".into(),
                ));
            }
            let mut positionals = Vec::new();
            let mut issue = None;
            let mut dry_run = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--issue" => issue = Some(next_val(rest, &mut i, "--issue")?),
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("progress add 不支持参数 {other:?}"),
                        ));
                    }
                    other => positionals.push(other.to_string()),
                }
                i += 1;
            }
            let (id, text) = if issue.is_some() {
                (None, positionals.join(" "))
            } else {
                if positionals.len() < 2 {
                    return Err(OpError::new(
                        ErrorCode::InvalidArgs,
                        "用法: si progress add <id> <text>",
                    ));
                }
                (Some(positionals[0].clone()), positionals[1..].join(" "))
            };
            Ok(ParsedCli::cmd(Command::ProgressAdd {
                id,
                issue,
                text,
                dry_run,
            }))
        }
        "list" | "ls" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si progress list [<id>] [--issue <key>]\n".into(),
                ));
            }
            let (id, issue) = parse_id_or_issue(rest, "progress list")?;
            Ok(ParsedCli::cmd(Command::ProgressList { id, issue }))
        }
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("未知 progress 子命令 {other:?}，支持 add / list"),
        )),
    }
}

fn parse_note(args: &[String]) -> Result<ParsedCli, OpError> {
    if args.is_empty() || (args.len() == 1 && has_help(args)) {
        return Ok(ParsedCli::Help(
            "用法:\n  si note get [--week <week>]\n  si note append [<text>] [--week <week>] [--stdin] [--dry-run]\n  si note set [<text>] [--week <week>] [--stdin] [--dry-run]\n".into(),
        ));
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "get" | "show" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(
                    "用法: si note get [--week <week>]\n".into(),
                ));
            }
            let mut week = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    other => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("note get 不支持参数 {other:?}"),
                        ));
                    }
                }
                i += 1;
            }
            Ok(ParsedCli::cmd(Command::NoteGet { week }))
        }
        "append" | "set" => {
            if has_help(rest) {
                return Ok(ParsedCli::Help(format!(
                    "用法: si note {sub} [<text>] [--week <week>] [--stdin] [--dry-run]\n"
                )));
            }
            let mut week = None;
            let mut use_stdin = false;
            let mut dry_run = false;
            let mut parts = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--week" | "-w" => week = Some(next_val(rest, &mut i, "--week")?),
                    "--stdin" => use_stdin = true,
                    "--dry-run" => dry_run = true,
                    other if looks_like_flag(other) => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("note {sub} 不支持参数 {other:?}"),
                        ));
                    }
                    other => parts.push(other.to_string()),
                }
                i += 1;
            }
            let text = if use_stdin {
                let mut buf = String::new();
                io::stdin().read_to_string(&mut buf).map_err(|e| {
                    OpError::new(ErrorCode::IoError, format!("读取 stdin 失败: {e}"))
                })?;
                buf
            } else if !parts.is_empty() {
                parts.join(" ")
            } else {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("note {sub} 需要提供文本或使用 --stdin"),
                ));
            };
            let cmd = if sub == "append" {
                Command::NoteAppend {
                    week,
                    text,
                    dry_run,
                }
            } else {
                Command::NoteSet {
                    week,
                    text,
                    dry_run,
                }
            };
            Ok(ParsedCli::cmd(cmd))
        }
        other => Err(OpError::new(
            ErrorCode::InvalidArgs,
            format!("未知 note 子命令 {other:?}，支持 get / append / set"),
        )),
    }
}

fn parse_carry(args: &[String]) -> Result<ParsedCli, OpError> {
    if has_help(args) {
        return Ok(ParsedCli::Help(
            "用法: si carry (--from <week> | --ids <id1,id2,...>) [--to <week>] [--yes] [--dry-run]\n按原版三规则将未完成任务结转到目标周（批量结转默认需 --yes 确认）。\n".into(),
        ));
    }
    let mut from = None;
    let mut ids = Vec::new();
    let mut to = None;
    let mut yes = false;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => from = Some(next_val(args, &mut i, "--from")?),
            "--to" => to = Some(next_val(args, &mut i, "--to")?),
            "--ids" => {
                let raw = next_val(args, &mut i, "--ids")?;
                ids.extend(
                    raw.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                );
            }
            "--yes" | "-y" => yes = true,
            "--dry-run" => dry_run = true,
            other => {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("carry 不支持参数 {other:?}"),
                ));
            }
        }
        i += 1;
    }
    Ok(ParsedCli::cmd(Command::Carry {
        from,
        ids,
        to,
        yes,
        dry_run,
    }))
}

fn parse_export(args: &[String]) -> Result<ParsedCli, OpError> {
    if has_help(args) {
        return Ok(ParsedCli::Help(
            "用法: si export [--week <week>] [--format markdown|ai-brief]\n导出指定周的标准 Markdown 或 AI 周报上下文包。\n".into(),
        ));
    }
    let mut week = None;
    let mut format = ExportFormat::Markdown;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--week" | "-w" => week = Some(next_val(args, &mut i, "--week")?),
            "--format" | "-f" => {
                let raw = next_val(args, &mut i, "--format")?;
                format = match raw.trim().to_ascii_lowercase().as_str() {
                    "markdown" | "md" => ExportFormat::Markdown,
                    "ai-brief" | "brief" => ExportFormat::AiBrief,
                    other => {
                        return Err(OpError::new(
                            ErrorCode::InvalidArgs,
                            format!("不支持的导出格式 {other:?}，支持 markdown / ai-brief"),
                        ));
                    }
                };
            }
            other => {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("export 不支持参数 {other:?}"),
                ));
            }
        }
        i += 1;
    }
    Ok(ParsedCli::cmd(Command::Export { week, format }))
}

fn parse_setup(args: &[String]) -> Result<ParsedCli, OpError> {
    if has_help(args) {
        return Ok(ParsedCli::Help(
            "用法: si setup [--link-bin] [--bin-dir <dir>] [--install-skill] [--skill-dir <dir>]\n安装 si 命令行软链（默认 ~/.local/bin/si）和 Agent Skill（默认 ~/.agents/skills/si/SKILL.md）。未传参数时两项都执行。\n".into(),
        ));
    }
    let mut opts = SetupOpts::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--link-bin" => opts.link_bin = true,
            "--bin-dir" => {
                opts.link_bin = true;
                opts.bin_dir = Some(PathBuf::from(next_val(args, &mut i, "--bin-dir")?));
            }
            "--install-skill" => opts.install_skill = true,
            "--skill-dir" => {
                opts.install_skill = true;
                opts.skill_dir = Some(PathBuf::from(next_val(args, &mut i, "--skill-dir")?));
            }
            other => {
                return Err(OpError::new(
                    ErrorCode::InvalidArgs,
                    format!("setup 不支持参数 {other:?}"),
                ));
            }
        }
        i += 1;
    }
    if !opts.link_bin && !opts.install_skill {
        opts.link_bin = true;
        opts.install_skill = true;
    }
    Ok(ParsedCli::Setup(opts))
}

fn run_setup(opts: &SetupOpts) -> Result<Value, OpError> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| OpError::new(ErrorCode::IoError, "HOME 环境变量未设置"))?;
    let mut linked = None;
    let mut skill_installed = None;

    if opts.link_bin {
        let exe = env::current_exe().map_err(|e| {
            OpError::new(
                ErrorCode::IoError,
                format!("获取当前可执行文件路径失败: {e}"),
            )
        })?;
        let bin_dir = opts
            .bin_dir
            .clone()
            .unwrap_or_else(|| home.join(".local").join("bin"));
        fs::create_dir_all(&bin_dir).map_err(|e| {
            OpError::new(
                ErrorCode::IoError,
                format!("创建目录 {} 失败: {e}", bin_dir.display()),
            )
        })?;
        let dst = bin_dir.join("si");
        if dst.symlink_metadata().is_ok() {
            let meta = fs::symlink_metadata(&dst).map_err(|e| {
                OpError::new(
                    ErrorCode::IoError,
                    format!("读取 {} 失败: {e}", dst.display()),
                )
            })?;
            if meta.file_type().is_symlink() {
                fs::remove_file(&dst).map_err(|e| {
                    OpError::new(
                        ErrorCode::IoError,
                        format!("移除旧软链 {} 失败: {e}", dst.display()),
                    )
                })?;
            } else {
                return Err(OpError::new(
                    ErrorCode::IoError,
                    format!(
                        "目标 {} 已存在且不是软链，为避免误删请手动处理后再重试",
                        dst.display()
                    ),
                ));
            }
        }
        std::os::unix::fs::symlink(&exe, &dst).map_err(|e| {
            OpError::new(
                ErrorCode::IoError,
                format!("创建软链 {} -> {} 失败: {e}", dst.display(), exe.display()),
            )
        })?;
        linked = Some(json!({
            "link": dst.display().to_string(),
            "target": exe.display().to_string(),
            "inPath": path_contains(&bin_dir),
        }));
    }

    if opts.install_skill {
        let skill_dir = opts
            .skill_dir
            .clone()
            .unwrap_or_else(|| home.join(".agents").join("skills").join("si"));
        fs::create_dir_all(&skill_dir).map_err(|e| {
            OpError::new(
                ErrorCode::IoError,
                format!("创建 Skill 目录 {} 失败: {e}", skill_dir.display()),
            )
        })?;
        let skill_file = skill_dir.join("SKILL.md");
        fs::write(&skill_file, EMBEDDED_SKILL_MD).map_err(|e| {
            OpError::new(
                ErrorCode::IoError,
                format!("写入 {} 失败: {e}", skill_file.display()),
            )
        })?;
        skill_installed = Some(skill_file.display().to_string());
    }

    Ok(json!({
        "bin": linked,
        "skill": skill_installed,
    }))
}

fn path_contains(dir: &Path) -> bool {
    env::var_os("PATH")
        .map(|raw| env::split_paths(&raw).any(|p| p == dir))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Human-readable output
// ---------------------------------------------------------------------------

fn print_setup_human(data: &Value) {
    if let Some(bin) = data.get("bin").filter(|v| !v.is_null()) {
        println!(
            "CLI 软链已安装: {} -> {}",
            bin["link"].as_str().unwrap_or(""),
            bin["target"].as_str().unwrap_or("")
        );
        if bin["inPath"] == json!(false) {
            println!("提示: 请将 ~/.local/bin 加入 PATH，以便在任意终端直接运行 `si`");
        }
    }
    if let Some(skill) = data.get("skill").and_then(Value::as_str) {
        println!("Agent Skill 已安装: {skill}");
    }
}

fn print_human(cmd: &Command, data: &Value, mode: &str) {
    match cmd {
        Command::Doctor => {
            println!("肆 · ONES CLI 诊断 (mode={mode})");
            println!(
                "  App 在线: {} {}",
                if data["appRunning"].as_bool().unwrap_or(false) {
                    "是"
                } else {
                    "否（当前为离线直连模式）"
                },
                data["appPid"]
                    .as_u64()
                    .map(|p| format!("(PID {p}, v{})", data["appVersion"].as_str().unwrap_or("?")))
                    .unwrap_or_default()
            );
            println!("  数据文件: {}", data["dataPath"].as_str().unwrap_or("-"));
            println!("  IPC 路径: {}", data["socketPath"].as_str().unwrap_or("-"));
            let c = &data["counts"];
            println!(
                "  数据统计: 任务 {}（进行中 {} / 已完成 {} / 置顶 {}）· 标签 {} · 周笔记 {} · 富文本 {}",
                c["tasks"],
                c["openTasks"],
                c["completedTasks"],
                c["pinnedTasks"],
                c["tags"],
                c["weekNotes"],
                c["richContentTasks"]
            );
        }
        Command::TagList => {
            let tags = data["tags"].as_array();
            if tags.is_none_or(|t| t.is_empty()) {
                println!("暂无标签");
                return;
            }
            for tag in tags.unwrap() {
                println!(
                    "{}  {:<14}  {}  (进行中 {}/{})",
                    tag["shortId"].as_str().unwrap_or(""),
                    tag["name"].as_str().unwrap_or(""),
                    tag["colorHex"].as_str().unwrap_or(""),
                    tag["openTaskCount"],
                    tag["taskCount"]
                );
            }
        }
        Command::TaskList { .. } | Command::TaskSearch { .. } => {
            let tasks = data["tasks"].as_array();
            if tasks.is_none_or(|t| t.is_empty()) {
                println!("（无匹配任务）");
                return;
            }
            for t in tasks.unwrap() {
                print_task_line(t);
            }
        }
        Command::TaskShow { .. } => {
            let t = &data["task"];
            print_task_line(t);
            if let Some(p) = data.get("parent").filter(|v| !v.is_null()) {
                println!(
                    "  父任务: {} {}",
                    p["shortId"].as_str().unwrap_or(""),
                    p["title"].as_str().unwrap_or("")
                );
            }
            if let Some(notes) = t["notes"].as_str()
                && !notes.trim().is_empty()
            {
                println!("  备注:\n    {}", notes.replace('\n', "\n    "));
            }
            if let Some(links) = t["links"].as_array()
                && !links.is_empty()
            {
                for l in links {
                    println!("  链接: {}", l.as_str().unwrap_or(""));
                }
            }
            if let Some(progress) = t["progressNotes"].as_array()
                && !progress.is_empty()
            {
                println!("  进展记录 ({}):", progress.len());
                for p in progress {
                    println!(
                        "    - [{}] {}",
                        p["createdAt"].as_str().unwrap_or(""),
                        p["text"].as_str().unwrap_or("")
                    );
                }
            }
            if let Some(children) = t["children"].as_array()
                && !children.is_empty()
            {
                println!("  子任务 ({}):", children.len());
                for c in children {
                    print!("    ");
                    print_task_line(c);
                }
            }
        }
        Command::NoteGet { .. } => {
            print!("{}", data["markdown"].as_str().unwrap_or(""));
            if !data["markdown"].as_str().unwrap_or("").ends_with('\n') {
                println!();
            }
        }
        Command::Export {
            format: ExportFormat::Markdown,
            ..
        } => {
            print!("{}", data["markdown"].as_str().unwrap_or(""));
        }
        Command::ProgressList { .. } => {
            let items = data["progressNotes"].as_array();
            if items.is_none_or(|p| p.is_empty()) {
                println!("（暂无进展记录）");
                return;
            }
            for p in items.unwrap() {
                println!(
                    "[{}] {}",
                    p["createdAt"].as_str().unwrap_or(""),
                    p["text"].as_str().unwrap_or("")
                );
            }
        }
        _ => {
            println!("{}", serde_json::to_string_pretty(data).unwrap());
        }
    }
}

fn print_task_line(t: &Value) {
    let check = if t["completed"].as_bool().unwrap_or(false) {
        "[x]"
    } else {
        "[ ]"
    };
    let pin = if t["pinned"].as_bool().unwrap_or(false) {
        "📌 "
    } else {
        ""
    };
    let q = t["quadrant"].as_str().unwrap_or("q4").to_uppercase();
    let short = t["shortId"].as_str().unwrap_or("");
    let issue = t["issueKey"]
        .as_str()
        .map(|k| format!("{k} "))
        .unwrap_or_default();
    let title = t["title"].as_str().unwrap_or("");
    let tags = t["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| format!("#{s}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let due = t["dueDate"]
        .as_str()
        .and_then(|s| s.get(..16))
        .map(|s| format!(" @{}", s.replace('T', " ")))
        .unwrap_or_default();
    let tags_part = if tags.is_empty() {
        String::new()
    } else {
        format!(" {tags}")
    };
    println!("{check} {short} [{q}] {pin}{issue}{title}{tags_part}{due}");
}

fn root_help() -> String {
    format!(
        "si {} — 肆 · ONES（FourQuadrants-GPUI）命令行与 AI 接口\n\n\
用法:\n  si [全局选项] <子命令> [参数...]\n\n\
全局选项:\n  --json              强制输出结构化 JSON 信封（管道/非终端默认启用）\n  --plain             强制输出人类可读文本\n  --data <path>       操作指定的隔离 JSON 数据文件（不触发系统通知）\n  --offline           跳过 IPC 探测，直接走本地文件存储\n  -h, --help          显示帮助\n  -V, --version       显示版本\n\n\
子命令:\n  doctor              检查运行态、IPC 连通性、数据统计与草稿状态\n  tag list            列出标签与任务计数（简写: si tags）\n  task <subcommand>   任务增删改查、排期、Pin、层级管理（si task --help）\n  progress <add|list> 任务进展记录\n  note <get|append|set> 周 Markdown 笔记读写\n  carry               按原版三规则跨周结转任务\n  export              导出周 Markdown 或 ai-brief 周报素材\n  setup               一键安装 ~/.local/bin/si 软链与 Agent Skill\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn task_help() -> String {
    "用法: si task <子命令> [参数...]\n\n\
子命令:\n  list       按周、状态、象限、标签、逾期、未规划、置顶筛选任务\n  show       查看任务详情、进展记录与子任务树\n  search     全文搜索标题、备注、工单、链接与进展\n  add        新建任务或子任务（支持 --parse 智能解析与 --dedupe-issue）\n  edit       修改字段、标签、链接与备注（保护 RTFD 富文本与未保存草稿）\n  done       标记完成（幂等）\n  reopen     重新打开已完成任务（幂等）\n  pin        置顶到周历 Pin 区与顶部 Island 灵动岛\n  unpin      取消置顶\n  schedule   排期截止时间与系统提醒（--remind）\n  move       调整象限或所属周\n  reparent   调整父任务或提升为顶层（--top-level）\n  delete     删除任务及子任务树（需 --yes，建议先 --dry-run）\n"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn extracts_global_flags_anywhere_in_argv() {
        let (g, rest) = extract_global_opts(&s(&[
            "task",
            "list",
            "--week",
            "this",
            "--json",
            "--data",
            "/tmp/test.json",
        ]))
        .unwrap();
        assert_eq!(g.json, Some(true));
        assert_eq!(g.data, Some(PathBuf::from("/tmp/test.json")));
        assert_eq!(rest, s(&["task", "list", "--week", "this"]));
    }

    #[test]
    fn parses_core_subcommands() {
        let cmd = parse_command(&s(&[
            "task",
            "add",
            "测试任务",
            "--quadrant",
            "q1",
            "--tag",
            "ONES",
            "--due",
            "tomorrow 18:30",
            "--remind",
            "tomorrow 18:00",
            "--pin",
            "--dedupe-issue",
        ]))
        .unwrap();
        match cmd {
            ParsedCli::Command(c) => match *c {
                Command::TaskAdd {
                    title,
                    quadrant,
                    tags,
                    pin,
                    dedupe_issue,
                    ..
                } => {
                    assert_eq!(title.as_deref(), Some("测试任务"));
                    assert_eq!(quadrant.as_deref(), Some("q1"));
                    assert_eq!(tags, vec!["ONES"]);
                    assert!(pin);
                    assert!(dedupe_issue);
                }
                _ => panic!("expected TaskAdd"),
            },
            _ => panic!("expected TaskAdd"),
        }

        let sched = parse_command(&s(&[
            "task",
            "schedule",
            "8f3a1c",
            "2027-01-03",
            "15:00",
            "--remind",
            "2027-01-03 14:30",
        ]))
        .unwrap();
        match sched {
            ParsedCli::Command(c) => match *c {
                Command::TaskSchedule {
                    id, due, remind, ..
                } => {
                    assert_eq!(id.as_deref(), Some("8f3a1c"));
                    assert_eq!(due, "2027-01-03 15:00");
                    assert_eq!(remind, Some(Some("2027-01-03 14:30".into())));
                }
                _ => panic!("expected TaskSchedule"),
            },
            _ => panic!("expected TaskSchedule"),
        }
    }
}
