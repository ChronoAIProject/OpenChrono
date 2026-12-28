//! Bounded child-process execution with dedicated process-group cleanup, POSIX signal
//! forwarding (`SIGINT`, `SIGTERM`, `SIGHUP`), and shared incremental output buffers.
//!
//! Note on OS signal limits: `SIGKILL` (and `SIGSTOP`) cannot be intercepted or handled
//! in user space on POSIX; if an external supervisor sends `SIGKILL` directly to `openchrono`,
//! only a parent process-group/cgroup kill reaches separate child process groups.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, Once, mpsc};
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

const MAX_TRACKED_PGIDS: usize = 32;
const GRACE_DRAIN_AFTER_EXIT: Duration = Duration::from_millis(40);
const FINAL_DRAIN_AFTER_KILL: Duration = Duration::from_millis(250);

#[allow(
    clippy::declare_interior_mutable_const,
    reason = "Array repeat initializer constructs 32 independent zeroed AtomicI32 slots"
)]
const ZERO_PGID: AtomicI32 = AtomicI32::new(0);
static ACTIVE_PGIDS: [AtomicI32; MAX_TRACKED_PGIDS] = [ZERO_PGID; MAX_TRACKED_PGIDS];
static INTERRUPTED_SIGNAL: AtomicI32 = AtomicI32::new(0);
static SIGNAL_INIT: Once = Once::new();

// verus-boundary 9461de4e5c576438d61032435c90ee4d0627409c90b340dbd959651981f1f547 mechanical: async-signal-safe POSIX handler for SIGINT, SIGTERM and SIGHUP that scans active child process groups, records the signal and kills them.
extern "C" fn termination_signal_handler(sig: libc::c_int) {
    let prev = INTERRUPTED_SIGNAL.swap(sig, Ordering::SeqCst);
    for slot in &ACTIVE_PGIDS {
        let pgid = slot.load(Ordering::SeqCst);
        if pgid > 0 {
            // SAFETY: `libc::kill` is async-signal-safe under POSIX.
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
    if prev != 0 {
        // Second signal while unwinding: restore default disposition and re-raise immediately.
        unsafe {
            let _ = libc::signal(sig, libc::SIG_DFL);
            let _ = libc::raise(sig);
        }
    }
}

// verus-boundary 386a21f441cb8497dc6d3ab1dea61bfe46872c3fa604999953177c5ee1724251 mechanical: iterates SIGINT, SIGTERM and SIGHUP once per process to install the async-signal-safe POSIX signal handler.
pub fn install_signal_handlers() {
    SIGNAL_INIT.call_once(|| {
        for &sig in &[libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = termination_signal_handler as *const () as libc::sighandler_t;
                sa.sa_flags = libc::SA_RESTART;
                let _ = libc::sigemptyset(&mut sa.sa_mask);
                let _ = libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    });
}

// verus-boundary f5f5218dead38b32bef3d2410510b243138ca03ee0d14e959964be744a1c1cbe mechanical: reads the recorded POSIX termination signal (`SIGINT`, `SIGTERM` or `SIGHUP`) if one arrived.
pub fn interrupted_signal() -> Option<i32> {
    let sig = INTERRUPTED_SIGNAL.load(Ordering::SeqCst);
    if sig != 0 { Some(sig) } else { None }
}

// verus-boundary 632f60ebeed5488e371c736a212aee1fca32d3ed537055d06951b9d36c869b5b mechanical: checks positive process-group ID and dispatches POSIX SIGKILL to `-pid` so child and grandchild processes terminate together.
pub fn kill_process_group(pgid: u32) {
    if let Ok(pid) = i32::try_from(pgid) {
        if pid > 0 {
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

struct ActivePgidGuard {
    pgid: u32,
    slot_idx: Option<usize>,
}

impl ActivePgidGuard {
    // verus-boundary e063cd98288d0e1702e74fb8de2ffdb56f279221dd78ea21675e2ebdffde9916 mechanical: scans the lock-free `ACTIVE_PGIDS` table to register a spawned child process group and immediately kills it if a signal raced with `spawn`.
    fn register(pgid: u32) -> Self {
        let mut slot_idx = None;
        if let Ok(pid_i32) = i32::try_from(pgid) {
            if pid_i32 > 0 {
                for (idx, slot) in ACTIVE_PGIDS.iter().enumerate() {
                    if slot
                        .compare_exchange(0, pid_i32, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        slot_idx = Some(idx);
                        break;
                    }
                }
            }
        }
        if interrupted_signal().is_some() {
            kill_process_group(pgid);
        }
        Self { pgid, slot_idx }
    }
}

impl Drop for ActivePgidGuard {
    // verus-boundary 0daa3cac598a67f3c9f3aedcd34b24cf8e8ce9ddab10eccd1ce2fab64a94d232 mechanical: checks whether an `ACTIVE_PGIDS` slot was claimed, kills any remaining background processes in the child's process group, and clears the slot on scope exit.
    fn drop(&mut self) {
        kill_process_group(self.pgid);
        if let Some(idx) = self.slot_idx {
            ACTIVE_PGIDS[idx].store(0, Ordering::SeqCst);
        }
    }
}

// verus-boundary b70d0a74855992175fa457d569a1073967e210c58beb7e2cac71b97906b55add mechanical: streams bytes from a child pipe incrementally into a shared buffer up to `max_bytes`, setting `exceeded` on overflow.
fn drain_stream_incremental<R: Read>(
    mut reader: R,
    max_bytes: usize,
    shared_buf: &Mutex<Vec<u8>>,
    exceeded: &AtomicBool,
    done_tx: &mpsc::SyncSender<()>,
) {
    let mut chunk = [0u8; 16384];
    let mut total = 0usize;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let mut guard = shared_buf.lock().unwrap_or_else(|e| e.into_inner());
                let remaining = max_bytes.saturating_sub(total);
                let to_keep = n.min(remaining);
                if to_keep > 0 {
                    guard.extend_from_slice(&chunk[..to_keep]);
                }
                drop(guard);
                total = total.saturating_add(n);
                if total > max_bytes {
                    exceeded.store(true, Ordering::SeqCst);
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = done_tx.send(());
}

// verus-boundary fef567a96f46407c114640b4a06a7f8c1dc15c70de06a1f289b296829616523e mechanical: spawns a command in its own process group (`process_group(0)`), tracks it for POSIX signal cleanup, streams stdout/stderr incrementally into shared buffers, and terminates the entire process group on normal exit, timeout, overflow or interruption.
pub fn run_bounded_process(
    argv: &[String],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
) -> Result<BoundedProcessOutput, String> {
    install_signal_handlers();
    if let Some(sig) = interrupted_signal() {
        return Err(format!("Interrupted by signal {sig}"));
    }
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
    let _pgid_guard = ActivePgidGuard::register(pgid);

    let out_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture child stdout".to_owned())?;
    let err_pipe = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture child stderr".to_owned())?;

    let stdout_shared = Arc::new(Mutex::new(Vec::new()));
    let stderr_shared = Arc::new(Mutex::new(Vec::new()));
    let out_exceeded = Arc::new(AtomicBool::new(false));
    let err_exceeded = Arc::new(AtomicBool::new(false));
    let (out_done_tx, out_done_rx) = mpsc::sync_channel::<()>(1);
    let (err_done_tx, err_done_rx) = mpsc::sync_channel::<()>(1);

    let out_buf_cl = Arc::clone(&stdout_shared);
    let out_exc_cl = Arc::clone(&out_exceeded);
    thread::spawn(move || {
        drain_stream_incremental(
            out_pipe,
            max_stdout_bytes,
            &out_buf_cl,
            &out_exc_cl,
            &out_done_tx,
        );
    });

    let err_buf_cl = Arc::clone(&stderr_shared);
    let err_exc_cl = Arc::clone(&err_exceeded);
    thread::spawn(move || {
        drain_stream_incremental(
            err_pipe,
            max_stderr_bytes,
            &err_buf_cl,
            &err_exc_cl,
            &err_done_tx,
        );
    });

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut out_eof = false;
    let mut err_eof = false;

    let exit_code = loop {
        if let Some(sig) = interrupted_signal() {
            kill_process_group(pgid);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Interrupted by signal {sig}"));
        }
        if out_done_rx.try_recv().is_ok() {
            out_eof = true;
        }
        if err_done_rx.try_recv().is_ok() {
            err_eof = true;
        }
        if out_exceeded.load(Ordering::SeqCst) || err_exceeded.load(Ordering::SeqCst) {
            kill_process_group(pgid);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(sig) = interrupted_signal() {
                    kill_process_group(pgid);
                    return Err(format!("Interrupted by signal {sig}"));
                }
                break status.code();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_group(pgid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                kill_process_group(pgid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed waiting on {}: {e}", argv[0]));
            }
        }
    };

    // Give reader threads a brief window to drain bytes written immediately before child exit,
    // then terminate any leftover background processes holding inherited pipes open.
    if !out_eof {
        out_eof = out_done_rx.recv_timeout(GRACE_DRAIN_AFTER_EXIT).is_ok();
    }
    if !err_eof {
        err_eof = err_done_rx.recv_timeout(GRACE_DRAIN_AFTER_EXIT).is_ok();
    }
    kill_process_group(pgid);
    let final_deadline = Instant::now() + FINAL_DRAIN_AFTER_KILL;
    if !out_eof {
        let rem = final_deadline.saturating_duration_since(Instant::now());
        let _ = out_done_rx.recv_timeout(rem);
    }
    if !err_eof {
        let rem = final_deadline.saturating_duration_since(Instant::now());
        let _ = err_done_rx.recv_timeout(rem);
    }

    let output_exceeded =
        out_exceeded.load(Ordering::SeqCst) || err_exceeded.load(Ordering::SeqCst);
    let stdout = std::mem::take(&mut *stdout_shared.lock().unwrap_or_else(|e| e.into_inner()));
    let stderr = std::mem::take(&mut *stderr_shared.lock().unwrap_or_else(|e| e.into_inner()));

    Ok(BoundedProcessOutput {
        exit_code,
        timed_out,
        output_exceeded,
        stdout,
        stderr,
    })
}
