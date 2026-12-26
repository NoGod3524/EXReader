# SPDX-License-Identifier: MIT
"""Lifetime of one local EXReader build or foreground agent, including its children."""

import ctypes
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time


class WindowsJob:
    """A non-inheritable Job handle. Closing it also stops grandchildren."""

    def __init__(self):
        from ctypes import wintypes as w

        class Limits(ctypes.Structure):
            _fields_ = [
                ("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64),
                ("flags", w.DWORD), ("min_ws", ctypes.c_size_t), ("max_ws", ctypes.c_size_t),
                ("active", w.DWORD), ("affinity", ctypes.c_size_t),
                ("priority", w.DWORD), ("scheduling", w.DWORD),
            ]

        class Extended(ctypes.Structure):
            _fields_ = [("basic", Limits), ("io", ctypes.c_uint64 * 6),
                        ("memory", ctypes.c_size_t * 4)]

        dll = ctypes.WinDLL("kernel32", use_last_error=True)

        def api(name, result, *params):
            proc = getattr(dll, name)
            proc.restype, proc.argtypes = result, list(params)
            return proc

        create = api("CreateJobObjectW", w.HANDLE, w.LPVOID, w.LPCWSTR)
        set_info = api("SetInformationJobObject", w.BOOL, w.HANDLE, ctypes.c_int,
                       w.LPVOID, w.DWORD)
        self.assign = api("AssignProcessToJobObject", w.BOOL, w.HANDLE, w.HANDLE)
        self.query = api("QueryInformationJobObject", w.BOOL, w.HANDLE, ctypes.c_int,
                         w.LPVOID, w.DWORD, w.LPVOID)
        self.image = api("QueryFullProcessImageNameW", w.BOOL, w.HANDLE, w.DWORD,
                         w.LPWSTR, ctypes.POINTER(w.DWORD))
        self.open_process = api("OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
        self.close_handle = api("CloseHandle", w.BOOL, w.HANDLE)
        self.handle = create(None, None)
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())
        info = Extended()
        info.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not set_info(self.handle, 9, ctypes.byref(info), ctypes.sizeof(info)):
            err = ctypes.get_last_error()
            self.close()
            raise ctypes.WinError(err)

    def attach(self, pid):
        handle = self.open_process(0x0101, False, pid)  # SET_QUOTA | TERMINATE
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not self.assign(self.handle, handle):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            self.close_handle(handle)

    def may_run(self, names):
        """Defer optional cleanup if we cannot inspect this job's entire process list."""
        from ctypes import wintypes as w

        class Members(ctypes.Structure):
            _fields_ = [("assigned", w.DWORD), ("listed", w.DWORD),
                        ("ids", ctypes.c_size_t * 512)]

        members = Members()
        # JobObjectBasicProcessIdList lists this job only, including grandchildren.
        if not self.query(self.handle, 3, ctypes.byref(members), ctypes.sizeof(members), None):
            return True
        if members.assigned != members.listed or members.listed > len(members.ids):
            return True
        path = ctypes.create_unicode_buffer(32768)
        for pid in members.ids[:members.listed]:
            handle = self.open_process(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
            if not handle:
                return True
            try:
                length = w.DWORD(len(path))
                if not self.image(handle, 0, path, ctypes.byref(length)):
                    return True
                if Path(path.value).name.lower() in names:
                    return True
            finally:
                self.close_handle(handle)
        return False

    def close(self):
        if self.handle:
            self.close_handle(self.handle)
            self.handle = None


def resolve_cli(argv):
    """Resolve the local Windows CLI, without shell command interpolation."""
    if os.name != "nt" or not argv:
        return argv
    program = argv[0].lower()
    if program == "codex" and os.getenv("APPDATA"):
        js = Path(os.environ["APPDATA"]) / "npm/node_modules/@openai/codex/bin/codex.js"
        node = shutil.which("node.exe")
        if js.is_file() and node:
            return [node, str(js), *argv[1:]]
    if program in {"agy", "agv", "claude", "codex"}:
        name = "agy" if program == "agv" else program
        found = shutil.which(name + ".exe")
        if not found and name == "claude":
            local = Path.home() / ".local/bin/claude.exe"
            if local.is_file():
                found = str(local)
        if not found:
            raise FileNotFoundError(f"No foreground {name} executable. Specify its full path.")
        return [found, *argv[1:]]
    return argv


def worker(argv):
    # No user command can run until the supervisor has attached this process.
    gate = Path(os.environ["EXR_RUN_DIR"]) / ".started"
    deadline = time.monotonic() + 15
    while not gate.is_file():
        if time.monotonic() > deadline:
            return 125
        time.sleep(0.02)
    if os.name != "nt":
        os.execvpe(argv[0], argv, os.environ)
    try:
        return subprocess.call(resolve_cli(argv))
    except OSError as exc:
        print(f"EXReader could not start child: {exc}", file=sys.stderr)
        return 127


class Tree:
    def __init__(self):
        self.proc = None
        self.job = WindowsJob() if os.name == "nt" else None

    def start(self, argv, env):
        self.proc = subprocess.Popen(
            [sys.executable, "-I", "-B", str(Path(__file__).resolve()), *argv],
            env=env, start_new_session=os.name != "nt",
        )
        if self.job:
            self.job.attach(self.proc.pid)
        return self.proc.pid

    def release(self, directory):
        (directory / ".started").touch(exist_ok=False)

    def close(self):
        if self.job:
            self.job.close()
        if self.proc is None:
            return
        if os.name != "nt":
            try:
                os.killpg(self.proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=10)


if __name__ == "__main__":
    sys.exit(worker(sys.argv[1:]))
