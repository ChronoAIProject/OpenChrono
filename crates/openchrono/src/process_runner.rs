//! Bounded child-process execution with dedicated process-group cleanup and bounded pipe drains.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct BoundedProcessOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output_exceeded: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

// verus-boundary d14b534d1bf424029b9ab1406565d66a367003734358906a47c3df0f27cdf312 mechanical: checks positive process-group ID and dispatches POSIX SIGKILL to the negative process group so child and grandchild processes terminate together.
fn kill_process_group(pgid: u32) {
    if let Ok(pid) = i32::try_from(pgid) {
        if pid > 0 {
            // SAFETY: `kill` with a negative PGID is async-signal-safe POSIX process-group signaling.
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

// verus-boundary af956666ee2b31e52f38f7a2bc8bbfb354c1b12d1a7d8a160f117b18f7155673 mechanical: spawns a command in its own process group (`process_group(0)`), polls byte caps and wall-clock deadline, kills the full process group on timeout or overflow, and bounds pipe reader waits.
pub fn run_bounded_process(
    argv: &[String],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
) -> Result<BoundedProcessOutput, String> {
    if argv.is_empty() || argv.iter().any(|a| a.trim().is_empty()) {
        return Err("Command must be a non-empty string argument array.".to_owned());
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Required executable unavailable ({}): {e}", argv[0]))?;
    let pgid = child.id();

    let out_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture child stdout".to_owned())?;
    let err_pipe = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture child stderr".to_owned())?;

    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();

    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe
            .take((max_stdout_bytes + 1) as u64)
            .read_to_end(&mut buf);
        let _ = out_tx.send(buf);
    });
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe
            .take((max_stderr_bytes + 1) as u64)
            .read_to_end(&mut buf);
        let _ = err_tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut early_stdout: Option<Vec<u8>> = None;
    let mut early_stderr: Option<Vec<u8>> = None;
    let mut output_exceeded = false;

    let exit_code = loop {
        if early_stdout.is_none() {
            if let Ok(buf) = out_rx.try_recv() {
                if buf.len() > max_stdout_bytes {
                    output_exceeded = true;
                }
                early_stdout = Some(buf);
            }
        }
        if early_stderr.is_none() {
            if let Ok(buf) = err_rx.try_recv() {
                if buf.len() > max_stderr_bytes {
                    output_exceeded = true;
                }
                early_stderr = Some(buf);
            }
        }
        if output_exceeded {
            kill_process_group(pgid);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }

        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_group(pgid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                kill_process_group(pgid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed waiting on {}: {e}", argv[0]));
            }
        }
    };

    let drain_deadline = Instant::now() + PIPE_DRAIN_TIMEOUT;
    let stdout = match early_stdout {
        Some(buf) => buf,
        None => {
            let rem = drain_deadline.saturating_duration_since(Instant::now());
            out_rx.recv_timeout(rem).unwrap_or_default()
        }
    };
    let stderr = match early_stderr {
        Some(buf) => buf,
        None => {
            let rem = drain_deadline.saturating_duration_since(Instant::now());
            err_rx.recv_timeout(rem).unwrap_or_default()
        }
    };
    if stdout.len() > max_stdout_bytes || stderr.len() > max_stderr_bytes {
        output_exceeded = true;
    }

    Ok(BoundedProcessOutput {
        exit_code,
        timed_out,
        output_exceeded,
        stdout,
        stderr,
    })
}
