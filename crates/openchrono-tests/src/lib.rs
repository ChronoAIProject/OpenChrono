//! Shared test helpers for `openchrono-tests`.
//!
//! Builds the `openchrono` CLI once per test process into an isolated test build directory under
//! a cross-process lock, copies the compiled binary into a `0700` temporary folder private to the
//! current test process, and returns that immutable private copy so parallel tests and parallel
//! test binaries never execute a binary while Cargo replaces its inode on macOS (#65).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const TEMP_DIR_PREFIX: &str = "openchrono-test-bin-";

static TEST_BINARY_PATH: OnceLock<PathBuf> = OnceLock::new();
static BUILD_INVOCATIONS: AtomicUsize = AtomicUsize::new(0);

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn pid_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn reap_exited_process_temp_bins() {
    let self_pid = std::process::id();
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(rest) = name_str.strip_prefix(TEMP_DIR_PREFIX) else {
            continue;
        };
        let Some((pid_part, _)) = rest.split_once('-') else {
            continue;
        };
        let Ok(owner_pid) = pid_part.parse::<u32>() else {
            continue;
        };
        if owner_pid != self_pid && !pid_is_alive(owner_pid) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

struct BuildLockGuard {
    lock_dir: PathBuf,
}

impl BuildLockGuard {
    fn acquire(state_dir: &Path) -> Self {
        fs::create_dir_all(state_dir).expect("create .chrono-harness/state");
        let lock_dir = state_dir.join("openchrono-test-build.lock");
        let self_pid = std::process::id();
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut attempt = 0u64;

        loop {
            match fs::create_dir(&lock_dir) {
                Ok(()) => {
                    let pid_tmp = lock_dir.join("pid.tmp");
                    let pid_file = lock_dir.join("pid");
                    let _ = fs::write(&pid_tmp, format!("{self_pid}\n"));
                    let _ = fs::rename(&pid_tmp, &pid_file);
                    return Self { lock_dir };
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = if let Ok(raw_pid) = fs::read_to_string(lock_dir.join("pid")) {
                        raw_pid
                            .trim()
                            .parse::<u32>()
                            .map(|pid| !pid_is_alive(pid))
                            .unwrap_or(false)
                    } else {
                        fs::metadata(&lock_dir)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
                            .is_some_and(|age| age > Duration::from_secs(30))
                    };

                    if stale {
                        attempt += 1;
                        let reclaim = state_dir
                            .join(format!("openchrono-test-build.stale-{self_pid}-{attempt}"));
                        if fs::rename(&lock_dir, &reclaim).is_ok() {
                            let _ = fs::remove_dir_all(&reclaim);
                            continue;
                        }
                    }

                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for {}",
                        lock_dir.display()
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => panic!("failed to acquire {}: {err}", lock_dir.display()),
            }
        }
    }
}

impl Drop for BuildLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.lock_dir);
    }
}

/// Returns a process-private immutable copy of the compiled `openchrono` CLI binary, building it
/// at most once per test process.
pub fn openchrono_test_binary() -> &'static Path {
    let _ = (openchrono::VERSION, serde_json::Value::Null);
    TEST_BINARY_PATH
        .get_or_init(|| {
            reap_exited_process_temp_bins();

            let ws = workspace_root();
            let state_dir = ws.join(".chrono-harness/state");
            let _lock = BuildLockGuard::acquire(&state_dir);

            let target_dir = state_dir.join("openchrono-test-build");
            BUILD_INVOCATIONS.fetch_add(1, Ordering::SeqCst);
            let status = Command::new("cargo")
                .args([
                    "build",
                    "--quiet",
                    "--locked",
                    "--manifest-path",
                    "crates/openchrono/Cargo.toml",
                ])
                .arg("--target-dir")
                .arg(&target_dir)
                .current_dir(&ws)
                .status()
                .expect("build openchrono binary for test process");
            assert!(status.success(), "cargo build openchrono failed");

            let built_bin = target_dir.join("debug/openchrono");
            assert!(
                built_bin.is_file(),
                "expected built openchrono binary at {}",
                built_bin.display()
            );

            let private_dir = tempfile::Builder::new()
                .prefix(&format!("{TEMP_DIR_PREFIX}{}-", std::process::id()))
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()
                .expect("create private tempdir for openchrono test binary")
                .keep();
            let private_bin = private_dir.join("openchrono");
            fs::copy(&built_bin, &private_bin).expect("copy openchrono binary to process tempdir");
            fs::set_permissions(&private_bin, fs::Permissions::from_mode(0o755))
                .expect("chmod 0755 private openchrono binary");
            private_bin
        })
        .as_path()
}

/// Number of `cargo build` invocations executed by [`openchrono_test_binary`] in this process.
pub fn openchrono_test_build_count() -> usize {
    BUILD_INVOCATIONS.load(Ordering::SeqCst)
}
