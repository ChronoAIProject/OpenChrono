//! Bounded child-process execution with dedicated process-group cleanup, two-stage
//! `SIGTERM` -> `SIGKILL` escalation for nested tools, POSIX signal forwarding
//! (`SIGINT`, `SIGTERM`, `SIGHUP`), and shared incremental output buffers.
//!
//! Note on OS and upstream runner limits:
//! - `SIGKILL` (and `SIGSTOP`) cannot be intercepted or handled in user space on POSIX; if an
//!   external supervisor sends `SIGKILL` directly to `openchrono`, only a parent
//!   process-group/cgroup kill reaches separate child process groups.
//! - Two-stage `SIGTERM` -> `SIGKILL` escalation cleanly stops nested tools that manage their
//!   own child process groups (such as a bounded step invoking `openchrono gates` directly).
//!   However, when `openchrono check` invokes `chrono-harness check` (`0.4.1`), Chrono Harness
//!   spawns `chrono-judge-ci`, `chrono-judge-projects` and project operation processes in
//!   separate groups without forwarding `SIGINT`/`SIGTERM` to them; cleaning up that intermediate
//!   chain is tracked upstream in `chrono-harness/chrono-harness-runner#621`.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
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
const CHILD_TERM_GRACE_NORMAL: Duration = Duration::from_millis(2000);
const CHILD_TERM_GRACE_INTERRUPTED: Duration = Duration::from_millis(500);

#[allow(
    clippy::declare_interior_mutable_const,
    reason = "Array repeat initializer constructs 32 independent zeroed AtomicI32 slots"
)]
const ZERO_PGID: AtomicI32 = AtomicI32::new(0);
static ACTIVE_PGIDS: [AtomicI32; MAX_TRACKED_PGIDS] = [ZERO_PGID; MAX_TRACKED_PGIDS];
static INTERRUPTED_SIGNAL: AtomicI32 = AtomicI32::new(0);
static SIGNAL_EPOCH: AtomicUsize = AtomicUsize::new(0);
static SIGNAL_INIT: Once = Once::new();

// verus-boundary 32485dac09485975b366f597ac48bc4ad41d6ff176f8d52f2e1c6022acb6a48c mechanical: async-signal-safe POSIX handler for SIGINT, SIGTERM and SIGHUP that increments `SIGNAL_EPOCH`, scans active child process groups, and dispatches SIGTERM on first arrival (escalating to SIGKILL on repeated signal) while allowing post-interrupt cleanup to run unless signalled a third time.
extern "C" fn termination_signal_handler(sig: libc::c_int) {
    let prev = INTERRUPTED_SIGNAL.swap(sig, Ordering::SeqCst);
    let epoch_prev = SIGNAL_EPOCH.fetch_add(1, Ordering::SeqCst);
    let forward_sig = if prev == 0 {
        libc::SIGTERM
    } else {
        libc::SIGKILL
    };
    for slot in &ACTIVE_PGIDS {
        let pgid = slot.load(Ordering::SeqCst);
        if pgid > 0 {
            // SAFETY: `libc::kill` is async-signal-safe under POSIX.
            unsafe {
                let _ = libc::kill(-pgid, forward_sig);
            }
        }
    }
    if epoch_prev >= 2 {
        // Third signal while unwinding/cleaning up: restore default disposition and re-raise.
        unsafe {
            let _ = libc::signal(sig, libc::SIG_DFL);
            let _ = libc::raise(sig);
        }
    }
}

// verus-boundary 5655dd2caa8d622fee411d986598bd30bef3b88dbdf60cee2f44d0c31ce92bf7 mechanical: iterates SIGINT, SIGTERM and SIGHUP once per process (without `SA_RESTART` so blocking reads wake immediately on `EINTR`) to install the async-signal-safe POSIX child-cleanup signal handler.
pub fn install_signal_handlers() {
    SIGNAL_INIT.call_once(|| {
        for &sig in &[libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = termination_signal_handler as *const () as libc::sighandler_t;
                sa.sa_flags = 0;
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

// verus-boundary faab25a69132b7f5789cdcd11962776701e12d43740fbd7b17043ffb15ec2f58 mechanical: checks whether a termination signal was recorded to map unwinding cleanup to a shorter 500ms SIGTERM grace window so an outer 2s caller never races with inner cleanup.
fn current_term_grace() -> Duration {
    if interrupted_signal().is_some() {
        CHILD_TERM_GRACE_INTERRUPTED
    } else {
        CHILD_TERM_GRACE_NORMAL
    }
}

// verus-boundary d9652df2843f328515ef6fa424523ba033da145f9630f1d8a9ed8b9fc5c24085 mechanical: dispatches POSIX SIGTERM to `-pid`, polls `try_wait` and `kill(-pid, 0)` across `grace`, and escalates to SIGKILL only if members of the process group remain alive.
fn terminate_child_and_group(mut child: Option<&mut Child>, pgid: u32, grace: Duration) {
    let Ok(pid) = i32::try_from(pgid) else {
        return;
    };
    if pid <= 0 {
        return;
    }
    if let Some(c) = child.as_deref_mut() {
        let _ = c.try_wait();
    }
    if unsafe { libc::kill(-pid, 0) } != 0 {
        return;
    }
    unsafe {
        let _ = libc::kill(-pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + grace;
    loop {
        if let Some(c) = child.as_deref_mut() {
            let _ = c.try_wait();
        }
        if unsafe { libc::kill(-pid, 0) } != 0 {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    unsafe {
        let _ = libc::kill(-pid, libc::SIGKILL);
    }
    if let Some(c) = child {
        let _ = c.kill();
        while let Err(e) = c.wait() {
            if e.kind() != std::io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

// verus-boundary 536035bdb32590159515bc1dedb1ccaf673f79a8c07a56a435881e4fb21982f5 mechanical: terminates a child process group with two-stage SIGTERM -> SIGKILL escalation so nested process groups and temporary workspaces clean up before forced kill.
pub fn kill_process_group(pgid: u32) {
    terminate_child_and_group(None, pgid, current_term_grace());
}

struct ActivePgidGuard {
    pgid: u32,
    slot_idx: Option<usize>,
}

impl ActivePgidGuard {
    // verus-boundary 0e985d44f717aee57abfa2a761b411563b018ac75eb3f072caf2f1ae46dd9076 mechanical: scans the lock-free `ACTIVE_PGIDS` table to register a spawned child process group and immediately terminates it if an applicable signal raced with `spawn`.
    fn register(pgid: u32, allow_after_interrupt: bool, start_epoch: usize) -> Self {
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
        let raced = if allow_after_interrupt {
            SIGNAL_EPOCH.load(Ordering::SeqCst) != start_epoch
        } else {
            interrupted_signal().is_some()
        };
        if raced {
            kill_process_group(pgid);
        }
        Self { pgid, slot_idx }
    }
}

impl Drop for ActivePgidGuard {
    // verus-boundary 0daa3cac598a67f3c9f3aedcd34b24cf8e8ce9ddab10eccd1ce2fab64a94d232 mechanical: checks whether an `ACTIVE_PGIDS` slot was claimed, gracefully terminates any remaining background processes in the child's process group, and clears the slot on scope exit.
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

// verus-boundary 5bc4e22f874a67fcb8249023cb527e151db4e5357fdfd4decfb1c4976b25f8cf mechanical: spawns a command in its own process group (`process_group(0)`), tracks it for POSIX signal cleanup, streams stdout/stderr incrementally into shared buffers, and terminates the entire process group with SIGTERM -> SIGKILL escalation on normal exit, timeout, overflow or interruption.
pub fn run_bounded_process(
    argv: &[String],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
) -> Result<BoundedProcessOutput, String> {
    run_bounded_process_inner(
        argv,
        cwd,
        extra_env,
        timeout,
        max_stdout_bytes,
        max_stderr_bytes,
        false,
    )
}

// verus-boundary 6b77052f333c6f4977a77276fcb539f291352c6356ddc308493cd2d70dc24e6d mechanical: spawns a bounded teardown command (such as `docker compose down`) even after an earlier `SIGINT`/`SIGTERM` was recorded, aborting early only if a new signal arrives during cleanup.
pub fn run_bounded_cleanup_process(
    argv: &[String],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
) -> Result<BoundedProcessOutput, String> {
    run_bounded_process_inner(
        argv,
        cwd,
        extra_env,
        timeout,
        max_stdout_bytes,
        max_stderr_bytes,
        true,
    )
}

// verus-boundary e49959afafc10aa63afd4cf90c21b55455da0b14bffef6e635d8d0d865f301b9 mechanical: executes a bounded subprocess in its own process group with incremental stream draining, `SIGNAL_EPOCH`-aware interrupt tracking and two-stage SIGTERM -> SIGKILL group cleanup.
fn run_bounded_process_inner(
    argv: &[String],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    allow_after_interrupt: bool,
) -> Result<BoundedProcessOutput, String> {
    install_signal_handlers();
    let start_epoch = SIGNAL_EPOCH.load(Ordering::SeqCst);
    if !allow_after_interrupt {
        if let Some(sig) = interrupted_signal() {
            return Err(format!("Interrupted by signal {sig}"));
        }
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
    let _pgid_guard = ActivePgidGuard::register(pgid, allow_after_interrupt, start_epoch);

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

    let active_interrupt = || -> Option<i32> {
        if allow_after_interrupt {
            if SIGNAL_EPOCH.load(Ordering::SeqCst) != start_epoch {
                interrupted_signal()
            } else {
                None
            }
        } else {
            interrupted_signal()
        }
    };
    let effective_grace = || -> Duration {
        if active_interrupt().is_some() {
            CHILD_TERM_GRACE_INTERRUPTED
        } else {
            CHILD_TERM_GRACE_NORMAL
        }
    };

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut out_eof = false;
    let mut err_eof = false;

    let exit_code = loop {
        if let Some(sig) = active_interrupt() {
            terminate_child_and_group(Some(&mut child), pgid, effective_grace());
            return Err(format!("Interrupted by signal {sig}"));
        }
        if out_done_rx.try_recv().is_ok() {
            out_eof = true;
        }
        if err_done_rx.try_recv().is_ok() {
            err_eof = true;
        }
        if out_exceeded.load(Ordering::SeqCst) || err_exceeded.load(Ordering::SeqCst) {
            terminate_child_and_group(Some(&mut child), pgid, effective_grace());
            break None;
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(sig) = active_interrupt() {
                    terminate_child_and_group(None, pgid, effective_grace());
                    return Err(format!("Interrupted by signal {sig}"));
                }
                break status.code();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    terminate_child_and_group(Some(&mut child), pgid, effective_grace());
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                terminate_child_and_group(Some(&mut child), pgid, effective_grace());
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
    terminate_child_and_group(None, pgid, effective_grace());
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
