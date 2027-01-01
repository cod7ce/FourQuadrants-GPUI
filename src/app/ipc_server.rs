//! In-app Unix Domain Socket IPC server hosted by `Workspace`.
//!
//! Routes CLI commands onto the GPUI main thread so live mutations go through
//! `Workspace::try_change`, keeping `Store`'s optimistic-concurrency baseline,
//! the ⌘Z undo stack, open task dialogs, Island and macOS notifications in sync.

use super::*;
use four_quadrants::cli_ops::{ErrorCode, LiveContext, OpError, execute_command};
use four_quadrants::ipc::{self, IpcRequest, IpcResponse};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

pub(super) struct IpcServerHandle {
    stop: Arc<AtomicBool>,
    socket_path: PathBuf,
    _task: gpui::Task<()>,
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock the listener thread's blocking `accept()` if still waiting.
        let _ = UnixStream::connect(&self.socket_path);
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

struct PendingIpc {
    request: IpcRequest,
    reply: mpsc::SyncSender<IpcResponse>,
}

impl Workspace {
    pub fn start_ipc_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ipc_server.is_some() {
            return;
        }
        let socket_path = ipc::socket_path_for(&self.store.path);
        let bound = match ipc::bind_socket(&socket_path) {
            Ok(bound) => bound,
            Err(error) => {
                eprintln!("IPC server disabled: {error:#}");
                return;
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel::<PendingIpc>();

        let spawn_result = std::thread::Builder::new()
            .name("four-quadrants-ipc".into())
            .spawn(move || {
                for stream in bound.listener.incoming() {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        continue;
                    };
                    let tx = tx.clone();
                    let _ = ipc::serve_connection(stream, move |request| {
                        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                        if tx
                            .send(PendingIpc {
                                request,
                                reply: reply_tx,
                            })
                            .is_err()
                        {
                            return IpcResponse::err(OpError::new(
                                ErrorCode::IoError,
                                "应用主线程已退出",
                            ));
                        }
                        reply_rx.recv().unwrap_or_else(|_| {
                            IpcResponse::err(OpError::new(
                                ErrorCode::IoError,
                                "等待应用主线程响应失败",
                            ))
                        })
                    });
                }
            });

        if let Err(error) = spawn_result {
            eprintln!("Failed to spawn IPC listener thread: {error:#}");
            return;
        }

        let rx = Arc::new(Mutex::new(rx));
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let rx_bg = Arc::clone(&rx);
                let next = cx
                    .background_executor()
                    .spawn(async move {
                        let guard = rx_bg.lock().ok()?;
                        guard.recv().ok()
                    })
                    .await;
                let Some(pending) = next else {
                    break;
                };
                let delivered = this.update_in(cx, |workspace, window, cx| {
                    let response = workspace.handle_ipc_request(pending.request, window, cx);
                    let _ = pending.reply.send(response);
                });
                if delivered.is_err() {
                    break;
                }
            }
        });

        self.ipc_server = Some(IpcServerHandle {
            stop,
            socket_path,
            _task: task,
        });
    }

    pub(super) fn ipc_socket_online(&self) -> Option<&Path> {
        self.ipc_server
            .as_ref()
            .map(|handle| handle.socket_path.as_path())
    }

    pub fn install_cli_and_skill(&mut self, open_settings: bool, cx: &mut Context<Self>) {
        if open_settings {
            self.page = Page::Settings;
            self.settings_editor.show_data_tab();
        }
        let en = self.doc.settings.language == "en";
        let Some(si_bin) = bundled_si_path() else {
            self.error = Some(
                if en {
                    "Bundled `si` CLI executable was not found next to the app binary."
                } else {
                    "未在应用包内找到 `si` 命令行工具，请确认使用完整构建包运行。"
                }
                .to_string(),
            );
            cx.notify();
            return;
        };
        self.cli_setup_notice = Some(if en {
            "Installing `si` CLI and AI Skill…".to_string()
        } else {
            "正在安装 `si` 命令行工具与 AI Skill…".to_string()
        });
        self.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_bundled_si_setup(&si_bin) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let en = this.doc.settings.language == "en";
                match result {
                    Ok(summary) => {
                        let mut message = if en {
                            format!("Installed: {} & {}", summary.bin_link, summary.skill_path)
                        } else {
                            format!("安装完成：{} 与 {}", summary.bin_link, summary.skill_path)
                        };
                        if !summary.in_path {
                            message.push_str(if en {
                                " (add ~/.local/bin to PATH to run `si` from any terminal)"
                            } else {
                                "（请确保 ~/.local/bin 已加入 PATH）"
                            });
                        }
                        this.cli_setup_notice = Some(message.clone());
                        this.status = message;
                        this.error = None;
                    }
                    Err(error) => {
                        this.cli_setup_notice = None;
                        this.error = Some(format!(
                            "{}: {error:#}",
                            if en {
                                "CLI & AI Skill installation failed"
                            } else {
                                "安装命令行工具与 AI Skill 失败"
                            }
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn live_ipc_context(&self, cx: &App) -> LiveContext {
        LiveContext {
            app_pid: Some(std::process::id()),
            app_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            data_path: Some(self.store.path.display().to_string()),
            socket_path: Some(ipc::socket_path_for(&self.store.path).display().to_string()),
            backup_exists: Some(self.store.backup_path().exists()),
            open_editor_task_id: self.editor.as_ref().map(|e| e.id.clone()),
            open_editor_dirty_fields: self
                .editor
                .as_ref()
                .map(|e| e.dirty_fields(cx))
                .unwrap_or_default(),
            rich_session_task_ids: self.rich_sessions.iter().cloned().collect(),
            active_note_week: Some(self.week),
            note_has_unsaved_draft: self.note_has_unsaved_draft(cx),
        }
    }

    fn handle_ipc_request(
        &mut self,
        request: IpcRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> IpcResponse {
        let ctx = self.live_ipc_context(cx);
        let today = model::today();
        let mut next = self.doc.clone();
        let outcome = match execute_command(&mut next, &request.command, &ctx, today) {
            Ok(outcome) => outcome,
            Err(error) => return IpcResponse::err(error),
        };
        if !outcome.mutated {
            return IpcResponse::ok(outcome.data, outcome.warnings);
        }
        if let Err(error) = self.try_change(cx, move |doc| {
            *doc = next;
            Ok(())
        }) {
            return IpcResponse::err(OpError::new(ErrorCode::IoError, format!("{error:#}")));
        }
        if outcome.touched_week_note == Some(self.week) {
            self.reset_note_editor(window, cx);
            cx.notify();
        }
        IpcResponse::ok(outcome.data, outcome.warnings)
    }
}

struct CliSetupSummary {
    bin_link: String,
    skill_path: String,
    in_path: bool,
}

pub(super) struct CliInstallStatus {
    pub bin_link: PathBuf,
    pub bin_installed: bool,
    pub skill_path: PathBuf,
    pub skill_installed: bool,
}

pub(super) fn current_cli_install_status() -> Option<CliInstallStatus> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let bin_link = home.join(".local").join("bin").join("si");
    let skill_path = home
        .join(".agents")
        .join("skills")
        .join("si")
        .join("SKILL.md");
    let bin_installed = bin_link.exists();
    let skill_installed = skill_path.is_file();
    Some(CliInstallStatus {
        bin_link,
        bin_installed,
        skill_path,
        skill_installed,
    })
}

fn bundled_si_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join("si");
    candidate.is_file().then_some(candidate)
}

fn run_bundled_si_setup(si_bin: &Path) -> anyhow::Result<CliSetupSummary> {
    let output = std::process::Command::new(si_bin)
        .args(["setup", "--link-bin", "--install-skill", "--json"])
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).map_err(|err| {
        anyhow::anyhow!(
            "unexpected output from `si setup` (status {:?}): {err}; stderr: {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })?;
    if !output.status.success() || parsed["ok"] != serde_json::json!(true) {
        let msg = parsed["error"]["message"]
            .as_str()
            .unwrap_or("unknown setup error");
        anyhow::bail!("{msg}");
    }
    Ok(CliSetupSummary {
        bin_link: parsed["data"]["bin"]["link"]
            .as_str()
            .unwrap_or("~/.local/bin/si")
            .to_string(),
        skill_path: parsed["data"]["skill"]
            .as_str()
            .unwrap_or("~/.agents/skills/si/SKILL.md")
            .to_string(),
        in_path: parsed["data"]["bin"]["inPath"].as_bool().unwrap_or(true),
    })
}
