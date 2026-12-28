"""Bounded execution of a trusted local check. Keep child output out of reports."""

import contextlib
import os
import signal
import subprocess
import threading
import time


LIMIT = 8 * 1024 * 1024


class Stopped(Exception):
    """Static diagnostic safe for a shared summary."""


def _stop(child):
    if os.name == "posix":
        with contextlib.suppress(OSError):
            os.killpg(child.pid, signal.SIGKILL)
    elif os.name == "nt":
        # Use the system tool to include children of the command on Windows.
        system = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
        with contextlib.suppress(OSError, subprocess.TimeoutExpired):
            subprocess.run([os.path.join(system, "taskkill.exe"), "/F", "/T", "/PID", str(child.pid)],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           timeout=5)
    with contextlib.suppress(OSError):
        if child.poll() is None:
            child.kill()
    with contextlib.suppress(OSError, subprocess.TimeoutExpired):
        child.wait(timeout=5)


def execute(argv, folder, seconds, *, separate=False):
    """Run without a shell. A descendant inheriting a pipe consumes the same budget."""
    end = time.monotonic() + seconds
    env = dict(os.environ, OPENCHRONO_PROJECT_DISPATCH="1", NO_COLOR="1")
    if os.name == "nt" and argv[0].lower().endswith((".bat", ".cmd")):
        raise Stopped("Use a native executable or an interpreter with an argument array.")
    errors = []
    data = bytearray()

    def drain(pipe, retain):
        count = 0
        with pipe:
            try:
                while True:
                    block = pipe.read(65536)
                    if not block:
                        return
                    count += len(block)
                    if count > LIMIT:
                        errors.append("A check exceeded the 8 MiB stream limit.")
                        return
                    if retain:
                        data.extend(block)
            except OSError:
                errors.append("Could not read check output.")

    workers = []
    child = None
    try:
        try:
            child = subprocess.Popen(argv, cwd=folder, env=env, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE if separate else subprocess.STDOUT,
                                     shell=False, start_new_session=os.name == "posix", bufsize=0)
        except FileNotFoundError:
            raise Stopped("Required program or working directory is missing.") from None
        except OSError:
            raise Stopped("Cannot start this check. Check the executable and its permissions.") from None
        workers.append(threading.Thread(target=drain, args=(child.stdout, True), daemon=True))
        if separate:
            workers.append(threading.Thread(target=drain, args=(child.stderr, False), daemon=True))
        for worker in workers:
            worker.start()
        while True:
            if errors:
                raise Stopped(errors[0])
            remaining = end - time.monotonic()
            if remaining <= 0:
                raise Stopped("Check timed out.")
            if child.poll() is not None and not any(worker.is_alive() for worker in workers):
                if errors:
                    raise Stopped(errors[0])
                return child.returncode, bytes(data)
            if child.returncode is not None:
                for worker in workers:
                    worker.join(timeout=min(remaining, .05))
            else:
                with contextlib.suppress(subprocess.TimeoutExpired):
                    child.wait(timeout=min(remaining, .05))
    except BaseException:
        if child is None:
            raise
        try:
            _stop(child)
        finally:
            # A second interrupt can arrive during the cleanup wait.
            try:
                for worker in workers:
                    if worker.is_alive():
                        worker.join(timeout=1)
            finally:
                for pipe in (child.stdout, child.stderr):
                    if pipe and not pipe.closed and not any(worker.is_alive() for worker in workers):
                        pipe.close()
        raise
