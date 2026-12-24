//! A private, bounded pipe to one generation of one extension.
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::timeout,
};

const LIMIT: u64 = 1024 * 1024;
type Reply<T> = Result<T, &'static str>;

struct Process {
    child: Child,
    reader: BufReader<ChildStdout>,
    input: ChildStdin,
}

impl Process {
    async fn exchange(&mut self, frame: &[u8]) -> Reply<String> {
        self.input
            .write_all(frame)
            .await
            .map_err(|_| "Extension input closed")?;
        self.input
            .write_all(b"\n")
            .await
            .map_err(|_| "Extension input closed")?;
        let mut response = Vec::new();
        (&mut self.reader)
            .take(LIMIT)
            .read_until(b'\n', &mut response)
            .await
            .map_err(|_| "Extension output closed")?;
        if response.pop() != Some(b'\n') {
            return Err("Incomplete extension response");
        }
        let value: Value =
            serde_json::from_slice(&response).map_err(|_| "Invalid extension response")?;
        if let Some(error) = value.get("error") {
            return Err(match error.as_str() {
                Some("syntax") => "Invalid JavaScript extension",
                Some("schema" | "tools" | "tool" | "input" | "name" | "duplicate") => {
                    "Invalid isolated tool definition"
                }
                Some("setup" | "rejected" | "unresolved") => {
                    "Unsupported or rejected extension operation"
                }
                Some("execute" | "output") => "Isolated tool failed",
                Some("size") => "Extension response too large",
                _ => "Extension failed",
            });
        }
        String::from_utf8(response).map_err(|_| "Invalid extension encoding")
    }
}

pub struct Worker(Mutex<Option<Process>>);
impl Worker {
    pub fn spawn(executable: &Path) -> Reply<Self> {
        if !executable.is_absolute() {
            return Err("Missing extension executable");
        }
        let mut child = Command::new(executable)
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Cannot start isolated extension")?;
        let reader = BufReader::new(child.stdout.take().ok_or("Missing extension output")?);
        let input = child.stdin.take().ok_or("Missing extension input")?;
        Ok(Self(Mutex::new(Some(Process {
            child,
            reader,
            input,
        }))))
    }

    pub async fn request(&self, frame: &str) -> Reply<String> {
        if frame.len() as u64 >= LIMIT || frame.contains(['\n', '\r']) {
            return Err("Invalid extension frame");
        }
        let mut slot = self.0.lock().await;
        // An interrupted exchange drops the child. Never let a delayed response
        // become the answer to another call or replay an operation on failure.
        let mut process = slot.take().ok_or("Extension has stopped")?;
        let response = timeout(Duration::from_secs(5), process.exchange(frame.as_bytes()))
            .await
            .map_err(|_| "Extension timed out")??;
        *slot = Some(process);
        Ok(response)
    }

    pub async fn close(&self) -> Reply<()> {
        let Some(mut process) = self.0.lock().await.take() else {
            return Ok(());
        };
        timeout(Duration::from_secs(2), async {
            process.exchange(br#"{"op":"close"}"#).await?;
            let status = process
                .child
                .wait()
                .await
                .map_err(|_| "Extension shutdown failed")?;
            if !status.success() {
                return Err("Extension shutdown failed");
            }
            Ok(())
        })
        .await
        .map_err(|_| "Extension shutdown timed out")?
    }
}
