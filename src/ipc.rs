//! Local Unix Domain Socket (UDS) IPC transport between the `si` CLI and the
//! live `肆 · ONES` GUI process.
//!
//! Security & reliability:
//! - Socket file is chmod `0600` (owner-only), zero TCP/HTTP ports exposed.
//! - Each `data.json` path derives its own socket path so `--data` test stores
//!   never interfere with the user's real running app.
//! - Stale sockets left by crashes are probed and cleaned before binding; live
//!   sockets owned by another instance are never unlinked.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cli_ops::{Command, OpError};

pub const IPC_PROTOCOL_VERSION: u32 = 1;
const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(15);
const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcRequest {
    pub version: u32,
    pub command: Command,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<OpError>,
}

impl IpcResponse {
    pub fn ok(data: Value, warnings: Vec<String>) -> Self {
        Self {
            ok: true,
            data: Some(data),
            warnings,
            error: None,
        }
    }

    pub fn err(error: OpError) -> Self {
        Self {
            ok: false,
            data: None,
            warnings: Vec::new(),
            error: Some(error),
        }
    }
}

/// Derives the IPC socket path for a given `data.json` path.
///
/// Normally places `ipc.sock` alongside `data.json`. Because macOS `sun_path`
/// is limited to 104 bytes, very deep test paths automatically hash to a short
/// deterministic path inside `std::env::temp_dir()`.
pub fn socket_path_for(data_path: &Path) -> PathBuf {
    let parent = data_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let candidate = parent.join("ipc.sock");
    if candidate.as_os_str().len() <= 96 {
        return candidate;
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in data_path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    std::env::temp_dir().join(format!("fq-si-{hash:016x}.sock"))
}

/// Guard holding a bound Unix socket path; removes the socket file on drop.
pub struct BoundSocket {
    pub listener: UnixListener,
    pub path: PathBuf,
}

impl Drop for BoundSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Binds a `0600` Unix Domain Socket at `path`, cleaning up stale socket files
/// left by terminated processes while refusing to hijack a live listener.
pub fn bind_socket(path: &Path) -> Result<BoundSocket> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create socket directory {}", parent.display()))?;
    }
    if path.exists() {
        match UnixStream::connect(path) {
            Ok(_) => {
                bail!(
                    "IPC socket {} is already owned by a live process",
                    path.display()
                );
            }
            Err(_) => {
                let _ = fs::remove_file(path);
            }
        }
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("failed to bind IPC socket {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("failed to chmod 0600 IPC socket {}", path.display()))?;
    Ok(BoundSocket {
        listener,
        path: path.to_path_buf(),
    })
}

/// Attempts to connect to a live IPC server and send one command.
/// Returns `Ok(None)` when no server is listening (caller should fall back to
/// offline direct `Store` mode).
pub fn try_send(socket_path: &Path, command: &Command) -> Result<Option<IpcResponse>> {
    if !socket_path.exists() {
        return Ok(None);
    }
    let mut stream = match UnixStream::connect(socket_path) {
        Ok(stream) => stream,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            return Ok(None);
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to connect to IPC socket {}", socket_path.display())
            });
        }
    };
    stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_IO_TIMEOUT))?;

    let req = IpcRequest {
        version: IPC_PROTOCOL_VERSION,
        command: command.clone(),
    };
    let mut payload = serde_json::to_vec(&req)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;

    let line = read_bounded_line(&mut stream)?;
    let resp: IpcResponse =
        serde_json::from_str(&line).context("invalid JSON response from live app IPC")?;
    Ok(Some(resp))
}

/// Reads a single JSON request from an accepted UnixStream and writes back the
/// response returned by `handler`.
pub fn serve_connection(
    mut stream: UnixStream,
    handler: impl FnOnce(IpcRequest) -> IpcResponse,
) -> Result<()> {
    stream.set_read_timeout(Some(SERVER_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SERVER_IO_TIMEOUT))?;

    let line = read_bounded_line(&mut stream)?;
    let response = match serde_json::from_str::<IpcRequest>(&line) {
        Ok(req) if req.version == IPC_PROTOCOL_VERSION => handler(req),
        Ok(req) => IpcResponse::err(OpError::new(
            crate::cli_ops::ErrorCode::InvalidArgs,
            format!(
                "unsupported IPC protocol version {} (expected {})",
                req.version, IPC_PROTOCOL_VERSION
            ),
        )),
        Err(err) => IpcResponse::err(OpError::new(
            crate::cli_ops::ErrorCode::InvalidArgs,
            format!("invalid IPC request JSON: {err}"),
        )),
    };

    let mut out = serde_json::to_vec(&response)?;
    out.push(b'\n');
    stream.write_all(&out)?;
    stream.flush()?;
    Ok(())
}

fn read_bounded_line(stream: &mut UnixStream) -> Result<String> {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > MAX_MESSAGE_BYTES {
                bail!("IPC message exceeds {MAX_MESSAGE_BYTES} byte limit");
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            break;
        }
        let take = available.len().min(chunk.len());
        if buf.len() + take > MAX_MESSAGE_BYTES {
            bail!("IPC message exceeds {MAX_MESSAGE_BYTES} byte limit");
        }
        chunk[..take].copy_from_slice(&available[..take]);
        buf.extend_from_slice(&chunk[..take]);
        reader.consume(take);
    }
    String::from_utf8(buf).context("IPC message is not valid UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_ops::{LiveContext, execute_command};
    use crate::model::{Document, today};
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn uds_roundtrip_and_chmod_0600() {
        let dir = std::env::temp_dir().join(format!("fq-ipc-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let data_path = dir.join("data.json");
        let sock_path = socket_path_for(&data_path);

        // No server yet -> try_send returns Ok(None)
        assert!(try_send(&sock_path, &Command::Doctor).unwrap().is_none());

        let bound = bind_socket(&sock_path).unwrap();
        let mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let doc = Arc::new(Mutex::new(Document::default()));
        let doc_srv = Arc::clone(&doc);
        let server = thread::spawn(move || {
            let (stream, _) = bound.listener.accept().unwrap();
            serve_connection(stream, |req| {
                let mut guard = doc_srv.lock().unwrap();
                match execute_command(&mut guard, &req.command, &LiveContext::default(), today()) {
                    Ok(out) => IpcResponse::ok(out.data, out.warnings),
                    Err(err) => IpcResponse::err(err),
                }
            })
            .unwrap();
        });

        let resp = try_send(
            &sock_path,
            &Command::TaskAdd {
                title: Some("通过 UDS 创建的任务".into()),
                parse: None,
                quadrant: Some("q1".into()),
                week: None,
                parent: None,
                due: None,
                remind: None,
                issue: None,
                tags: vec![],
                links: vec![],
                notes: None,
                pin: true,
                dedupe_issue: false,
                dry_run: false,
            },
        )
        .unwrap()
        .expect("should reach live socket");

        assert!(resp.ok);
        server.join().unwrap();
        assert_eq!(doc.lock().unwrap().tasks.len(), 1);
        assert_eq!(doc.lock().unwrap().pinned_task_ids.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
