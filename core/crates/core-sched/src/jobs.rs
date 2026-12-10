//! Long-running processes with bounded output (`AGT-007`).
//!
//! Jobs are started through the platform shell, their combined stdout and
//! stderr is kept in a bounded buffer (the head and the most recent tail), and
//! they can be polled, streamed from an offset, waited on and killed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;

use crate::shell::ShellKind;

pub const DEFAULT_HEAD_BYTES: usize = 8 * 1024;
pub const DEFAULT_TAIL_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Exited,
    Killed,
    Failed,
    /// The Core restarted while the job ran (`NFR-022`).
    Interrupted,
}

/// Keeps the first `head` bytes and the last `tail` bytes of a stream.
#[derive(Debug, Default)]
pub struct BoundedOutput {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    head_cap: usize,
    tail_cap: usize,
    total: u64,
}

impl BoundedOutput {
    pub fn new(head_cap: usize, tail_cap: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: Default::default(),
            head_cap,
            tail_cap,
            total: 0,
        }
    }

    pub fn push(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if self.head.len() < self.head_cap {
            let n = (self.head_cap - self.head.len()).min(data.len());
            self.head.extend_from_slice(&data[..n]);
            data = &data[n..];
        }
        self.tail.extend(data);
        while self.tail.len() > self.tail_cap {
            self.tail.pop_front();
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.total
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.total - self.head.len() as u64 - self.tail.len() as u64
    }

    /// Head, a marker for dropped bytes, then the tail.
    pub fn render(&self) -> String {
        let mut s = String::from_utf8_lossy(&self.head).into_owned();
        let dropped = self.dropped_bytes();
        if dropped > 0 {
            s.push_str(&format!("\n[... {dropped} bytes omitted ...]\n"));
        }
        let (a, b) = self.tail.as_slices();
        let mut t = a.to_vec();
        t.extend_from_slice(b);
        s.push_str(&String::from_utf8_lossy(&t));
        s
    }

    /// Bytes from absolute offset `from` that are still held, and the next offset.
    pub fn read_since(&self, from: u64) -> (String, u64) {
        let tail_start = self.total - self.tail.len() as u64;
        let mut out = Vec::new();
        let head_len = self.head.len() as u64;
        if from < head_len {
            out.extend_from_slice(&self.head[from as usize..]);
        }
        let start = from.max(tail_start).max(head_len);
        if start < self.total {
            let skip = (start - tail_start) as usize;
            out.extend(self.tail.iter().skip(skip));
        }
        (String::from_utf8_lossy(&out).into_owned(), self.total)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSnapshot {
    pub id: String,
    pub command: String,
    pub cwd: PathBuf,
    pub state: JobState,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub output: String,
    pub total_bytes: u64,
}

struct Job {
    command: String,
    cwd: PathBuf,
    started: Instant,
    finished: Mutex<Option<Instant>>,
    state: Mutex<(JobState, Option<i32>)>,
    output: Mutex<BoundedOutput>,
    done: watch::Receiver<bool>,
    pid: Option<u32>,
    kill: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

#[derive(Clone)]
pub struct JobRunner {
    jobs: Arc<Mutex<HashMap<String, Arc<Job>>>>,
    next: Arc<Mutex<u64>>,
    pub shell: ShellKind,
    pub head_bytes: usize,
    pub tail_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("no job with id {0}")]
    NotFound(String),
    #[error("could not start job: {0}")]
    Spawn(String),
}

#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub env: Vec<(String, String)>,
    /// Run at lower CPU priority so inference on the same machine is not slowed (`TOK-023`).
    pub low_priority: bool,
}

impl Default for JobRunner {
    fn default() -> Self {
        Self::new(ShellKind::detect())
    }
}

async fn pump(mut r: impl AsyncRead + Unpin, job: Arc<Job>) {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => job.output.lock().unwrap().push(&buf[..n]),
        }
    }
}

impl JobRunner {
    pub fn new(shell: ShellKind) -> Self {
        Self {
            jobs: Default::default(),
            next: Default::default(),
            shell,
            head_bytes: DEFAULT_HEAD_BYTES,
            tail_bytes: DEFAULT_TAIL_BYTES,
        }
    }

    pub fn start(
        &self,
        command: &str,
        cwd: impl Into<PathBuf>,
        opts: StartOptions,
    ) -> Result<String, JobError> {
        let cwd = cwd.into();
        let mut full = command.to_string();
        if opts.low_priority && cfg!(unix) && !cfg!(target_os = "android") {
            full = format!("nice -n 10 {}", self.shell.program());
            full = format!("{full} -c {}", shell_quote(command));
        }
        let mut cmd = Command::new(self.shell.program());
        cmd.args(self.shell.args(&full))
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| JobError::Spawn(e.to_string()))?;
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("job-{}", *n)
        };
        let (done_tx, done_rx) = watch::channel(false);
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel::<()>();
        let job = Arc::new(Job {
            command: command.to_string(),
            cwd,
            started: Instant::now(),
            finished: Mutex::new(None),
            state: Mutex::new((JobState::Running, None)),
            output: Mutex::new(BoundedOutput::new(self.head_bytes, self.tail_bytes)),
            done: done_rx,
            pid: child.id(),
            kill: Mutex::new(Some(kill_tx)),
        });
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let j = job.clone();
        tokio::spawn(async move {
            let out = tokio::spawn(pump(stdout, j.clone()));
            let err = tokio::spawn(pump(stderr, j.clone()));
            let result = tokio::select! {
                r = child.wait() => r.map(|s| (JobState::Exited, s.code())),
                _ = kill_rx => {
                    kill_tree(j.pid);
                    let _ = child.kill().await;
                    Ok((JobState::Killed, None))
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                let _ = out.await;
                let _ = err.await;
            })
            .await;
            *j.state.lock().unwrap() = match result {
                Ok((s, c)) => (s, c),
                Err(_) => (JobState::Failed, None),
            };
            *j.finished.lock().unwrap() = Some(Instant::now());
            let _ = done_tx.send(true);
        });
        self.jobs.lock().unwrap().insert(id.clone(), job);
        Ok(id)
    }

    fn get(&self, id: &str) -> Result<Arc<Job>, JobError> {
        self.jobs
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| JobError::NotFound(id.into()))
    }

    pub fn poll(&self, id: &str) -> Result<JobSnapshot, JobError> {
        let j = self.get(id)?;
        let (state, exit_code) = *j.state.lock().unwrap();
        let end = j.finished.lock().unwrap().unwrap_or_else(Instant::now);
        let out = j.output.lock().unwrap();
        Ok(JobSnapshot {
            id: id.into(),
            command: j.command.clone(),
            cwd: j.cwd.clone(),
            state,
            exit_code,
            elapsed_ms: (end - j.started).as_millis() as u64,
            output: out.render(),
            total_bytes: out.total_bytes(),
        })
    }

    /// Stream: new output since `offset`, and the next offset.
    pub fn read_since(&self, id: &str, offset: u64) -> Result<(String, u64), JobError> {
        Ok(self.get(id)?.output.lock().unwrap().read_since(offset))
    }

    /// Wait for the job to finish, up to `timeout`. Returns the snapshot either way.
    pub async fn wait(&self, id: &str, timeout: Option<Duration>) -> Result<JobSnapshot, JobError> {
        let mut rx = self.get(id)?.done.clone();
        let fut = async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        };
        match timeout {
            Some(t) => {
                let _ = tokio::time::timeout(t, fut).await;
            }
            None => fut.await,
        }
        self.poll(id)
    }

    pub fn kill(&self, id: &str) -> Result<(), JobError> {
        if let Some(tx) = self.get(id)?.kill.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<JobSnapshot> {
        let ids: Vec<String> = self.jobs.lock().unwrap().keys().cloned().collect();
        let mut v: Vec<_> = ids.iter().filter_map(|i| self.poll(i).ok()).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }
}

/// Kill the whole process group so build tools started by the shell die too.
fn kill_tree(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &format!("-{pid}")])
            .status();
    }
    #[cfg(windows)]
    if let Some(pid) = pid {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agt_007_bounded_output_keeps_head_and_tail() {
        let mut b = BoundedOutput::new(4, 6);
        b.push(b"abcdefghij");
        b.push(b"klmnop");
        assert_eq!(b.total_bytes(), 16);
        let r = b.render();
        assert!(r.starts_with("abcd"));
        assert!(r.ends_with("klmnop"));
        assert!(r.contains("6 bytes omitted"));
        let (s, next) = b.read_since(14);
        assert_eq!((s.as_str(), next), ("op", 16));
        let (s, _) = b.read_since(0);
        assert_eq!(s, "abcdklmnop");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agt_007_start_poll_wait_kill() {
        let r = JobRunner::new(ShellKind::Posix);
        let id = r
            .start(
                "echo one; sleep 0.2; echo two; exit 3",
                ".",
                StartOptions::default(),
            )
            .unwrap();
        let s = r.poll(&id).unwrap();
        assert_eq!(s.state, JobState::Running);
        let s = r.wait(&id, Some(Duration::from_secs(10))).await.unwrap();
        assert_eq!(s.state, JobState::Exited);
        assert_eq!(s.exit_code, Some(3));
        assert_eq!(s.output, "one\ntwo\n");

        let id = r
            .start(
                "sleep 30",
                ".",
                StartOptions {
                    low_priority: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let s = r.wait(&id, Some(Duration::from_millis(100))).await.unwrap();
        assert_eq!(s.state, JobState::Running);
        r.kill(&id).unwrap();
        let s = r.wait(&id, Some(Duration::from_secs(10))).await.unwrap();
        assert_eq!(s.state, JobState::Killed);
        assert!(s.elapsed_ms < 10_000);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agt_007_output_bounded_for_noisy_jobs() {
        let mut r = JobRunner::new(ShellKind::Posix);
        r.head_bytes = 100;
        r.tail_bytes = 100;
        let id = r
            .start(
                "i=0; while [ $i -lt 2000 ]; do echo line$i; i=$((i+1)); done",
                ".",
                StartOptions::default(),
            )
            .unwrap();
        let s = r.wait(&id, Some(Duration::from_secs(20))).await.unwrap();
        assert!(s.total_bytes > 10_000);
        assert!(s.output.len() < 300);
        assert!(s.output.contains("line1999"));
    }
}
