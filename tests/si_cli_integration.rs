//! End-to-end integration tests for the `si` CLI binary across both offline
//! direct-store mode and live Unix Domain Socket IPC mode.

use four_quadrants::cli_ops::{LiveContext, execute_command};
use four_quadrants::ipc::{IpcResponse, bind_socket, serve_connection, socket_path_for};
use four_quadrants::model::{Document, Tag, today, week_start};
use four_quadrants::store::Store;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;

fn si_bin() -> &'static str {
    env!("CARGO_BIN_EXE_si")
}

fn temp_store_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fq-si-e2e-{name}-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_si(data_path: &Path, args: &[&str]) -> Output {
    Command::new(si_bin())
        .arg("--data")
        .arg(data_path)
        .arg("--json")
        .args(args)
        .output()
        .expect("failed to execute si binary")
}

fn parse_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON stdout: {e}\nstatus={:?}\nstdout={stdout}\nstderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn offline_direct_store_full_lifecycle() {
    let dir = temp_store_dir("offline");
    let data_path = dir.join("data.json");

    let mut initial = Document::default();
    initial.tags.push(Tag {
        id: "tag-ones".into(),
        name: "ONES".into(),
        color_hex: "#2f6fd6".into(),
        sort_order: 0.0,
    });
    Store::at(data_path.clone()).save(&initial).unwrap();

    // 1. Doctor reports direct mode
    let out = run_si(&data_path, &["doctor"]);
    assert!(out.status.success());
    let json = parse_json(&out);
    assert_eq!(json["ok"], true);
    assert_eq!(json["mode"], "direct");
    assert_eq!(json["data"]["appRunning"], false);

    // 2. Add a task with parse + quadrant + tag + due + remind + pin
    let out = run_si(
        &data_path,
        &[
            "task",
            "add",
            "--parse",
            "ONES-777 排查同步超时 https://ones.cn/777",
            "--quadrant",
            "q1",
            "--tag",
            "ONES",
            "--due",
            "today 18:30",
            "--remind",
            "today 18:00",
            "--pin",
            "--dedupe-issue",
        ],
    );
    assert!(out.status.success());
    let added = parse_json(&out);
    assert_eq!(added["ok"], true);
    let task_id = added["data"]["task"]["id"].as_str().unwrap().to_string();
    let short_id = added["data"]["task"]["shortId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(added["data"]["task"]["issueKey"], "ONES-777");
    assert_eq!(added["data"]["task"]["pinned"], true);

    // 3. Add subtask & progress note & weekly note
    let out = run_si(
        &data_path,
        &["task", "add", "补齐单测", "--parent", &short_id],
    );
    assert!(out.status.success());

    let out = run_si(
        &data_path,
        &["progress", "add", &short_id, "已完成根因定位"],
    );
    assert!(out.status.success());

    let out = run_si(&data_path, &["note", "append", "- 周五完成了超时排查"]);
    assert!(out.status.success());

    // 4. Show & Export ai-brief
    let out = run_si(&data_path, &["task", "show", "--issue", "ONES-777"]);
    assert!(out.status.success());
    let shown = parse_json(&out);
    assert_eq!(
        shown["data"]["task"]["children"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        shown["data"]["task"]["progressNotes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let out = run_si(&data_path, &["export", "--format", "ai-brief"]);
    assert!(out.status.success());
    let brief = parse_json(&out);
    assert!(
        brief["data"]["weekNote"]
            .as_str()
            .unwrap()
            .contains("超时排查")
    );

    // 5. Delete without --yes exits 6 (ConfirmationRequired)
    let out = run_si(&data_path, &["task", "delete", &short_id]);
    assert_eq!(out.status.code(), Some(6));
    let err = parse_json(&out);
    assert_eq!(err["ok"], false);
    assert_eq!(err["error"]["code"], "CONFIRMATION_REQUIRED");
    assert_eq!(err["error"]["details"]["wouldDeleteCount"], 2);

    // 6. Delete with --yes succeeds and cascades subtask
    let out = run_si(&data_path, &["task", "delete", &short_id, "--yes"]);
    assert!(out.status.success());
    let del = parse_json(&out);
    assert_eq!(del["data"]["count"], 2);

    let final_doc = Store::at(data_path.clone()).load().unwrap();
    assert!(final_doc.tasks.is_empty());
    assert!(!final_doc.pinned_task_ids.contains(&task_id));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn live_ipc_mode_hot_sync_and_draft_conflict() {
    let dir = temp_store_dir("ipc");
    let data_path = dir.join("data.json");
    let sock_path = socket_path_for(&data_path);

    let mut initial = Document::default();
    let task_id = initial.add_task("正在编辑的任务", week_start(today()), 0);
    Store::at(data_path.clone()).save(&initial).unwrap();

    let bound = bind_socket(&sock_path).unwrap();
    let doc_arc = Arc::new(Mutex::new(initial));
    let doc_srv = Arc::clone(&doc_arc);
    let open_id = task_id.clone();
    let sock_display = sock_path.display().to_string();
    let data_display = data_path.display().to_string();

    // Serve 3 requests: doctor, conflicting edit (title dirty), non-conflicting progress add
    let handle = thread::spawn(move || {
        for _ in 0..3 {
            let (stream, _) = bound.listener.accept().unwrap();
            let doc_srv = Arc::clone(&doc_srv);
            let open_id = open_id.clone();
            let sock_display = sock_display.clone();
            let data_display = data_display.clone();
            serve_connection(stream, move |req| {
                let mut doc = doc_srv.lock().unwrap();
                let ctx = LiveContext {
                    app_pid: Some(std::process::id()),
                    app_version: Some(env!("CARGO_PKG_VERSION").into()),
                    data_path: Some(data_display),
                    socket_path: Some(sock_display),
                    backup_exists: Some(false),
                    open_editor_task_id: Some(open_id),
                    open_editor_dirty_fields: vec!["title".into()],
                    ..LiveContext::default()
                };
                match execute_command(&mut doc, &req.command, &ctx, today()) {
                    Ok(out) => IpcResponse::ok(out.data, out.warnings),
                    Err(err) => IpcResponse::err(err),
                }
            })
            .unwrap();
        }
    });

    // 1. Doctor reports IPC mode
    let out = run_si(&data_path, &["doctor"]);
    assert!(out.status.success());
    let doc_resp = parse_json(&out);
    assert_eq!(doc_resp["mode"], "ipc");
    assert_eq!(doc_resp["data"]["appRunning"], true);

    // 2. Editing dirty title fails with exit code 5 (DRAFT_CONFLICT)
    let out = run_si(
        &data_path,
        &["task", "edit", &task_id, "--title", "强改标题"],
    );
    assert_eq!(out.status.code(), Some(5));
    let conflict = parse_json(&out);
    assert_eq!(conflict["mode"], "ipc");
    assert_eq!(conflict["error"]["code"], "DRAFT_CONFLICT");

    // 3. Adding progress note does not conflict and succeeds over IPC
    let out = run_si(&data_path, &["progress", "add", &task_id, "IPC 热写入进展"]);
    assert!(out.status.success());
    let prog = parse_json(&out);
    assert_eq!(prog["mode"], "ipc");
    assert_eq!(prog["ok"], true);

    handle.join().unwrap();
    let updated = doc_arc.lock().unwrap();
    assert_eq!(updated.task(&task_id).unwrap().title, "正在编辑的任务");
    assert_eq!(updated.task(&task_id).unwrap().progress_notes.len(), 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn setup_installs_symlink_and_skill_into_isolated_dirs() {
    let dir = temp_store_dir("setup");
    let bin_dir = dir.join("bin");
    let skill_dir = dir.join("skills").join("si");

    let out = Command::new(si_bin())
        .args([
            "setup",
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--skill-dir",
            skill_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let json = parse_json(&out);
    assert_eq!(json["ok"], true);
    assert!(
        bin_dir
            .join("si")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let skill = fs::read_to_string(skill_dir.join("SKILL.md")).unwrap();
    assert!(skill.contains("name: si"));
    assert!(skill.contains("DRAFT_CONFLICT"));

    let _ = fs::remove_dir_all(&dir);
}
