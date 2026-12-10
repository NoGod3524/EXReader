"""Sample resident memory of the dedicated browser and its child processes."""
import ctypes as c
import os
import subprocess
from threading import Event, Thread
import time


if os.name == "nt":
    from ctypes import wintypes as w

    class ProcessEntry(c.Structure):
        _fields_ = [("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD),
                    ("heap", c.c_size_t), ("module", w.DWORD), ("threads", w.DWORD),
                    ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD),
                    ("name", w.WCHAR * 260)]

    class Counters(c.Structure):
        _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
            (name, c.c_size_t) for name in ("peak", "rss", "a", "b", "c", "d", "e", "f")]

    k = c.WinDLL("kernel32")
    def bind(name, result, *args):
        fn = getattr(k, name)
        fn.restype, fn.argtypes = result, args
        return fn
    snapshot = bind("CreateToolhelp32Snapshot", w.HANDLE, w.DWORD, w.DWORD)
    first = bind("Process32FirstW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
    next_entry = bind("Process32NextW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
    open_process = bind("OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
    close = bind("CloseHandle", w.BOOL, w.HANDLE)
    memory_info = bind("K32GetProcessMemoryInfo", w.BOOL, w.HANDLE, c.POINTER(Counters), w.DWORD)

    def processes():
        handle = snapshot(2, 0)
        if handle == c.c_void_p(-1).value:
            raise OSError("Cannot enumerate browser processes")
        entry = ProcessEntry(size=c.sizeof(ProcessEntry))
        try:
            ok = first(handle, c.byref(entry))
            while ok:
                yield entry.pid, entry.parent, None
                ok = next_entry(handle, c.byref(entry))
        finally:
            close(handle)

    def rss(pid):
        handle = open_process(0x1000, False, pid)
        if not handle:
            return 0
        counters = Counters(size=c.sizeof(Counters))
        try:
            return counters.rss if memory_info(handle, c.byref(counters), counters.size) else 0
        finally:
            close(handle)
else:
    def processes():
        table = subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss="], text=True)
        for line in table.splitlines():
            pid, parent, kib = map(int, line.split())
            yield pid, parent, kib * 1024


def tree_rss(root):
    rows = list(processes())
    children, sizes = {}, {}
    for pid, parent, value in rows:
        children.setdefault(parent, []).append(pid)
        sizes[pid] = value
    pending, total = [root], 0
    while pending:
        pid = pending.pop()
        if pid not in sizes:
            continue
        total += rss(pid) if os.name == "nt" else sizes[pid]
        pending.extend(children.get(pid, ()))
    return total


class Peak:
    def __init__(self, pid):
        self.pid = pid
        self.baseline = self.peak = tree_rss(pid)
        self.samples = 1
        self.stop = Event()
        self.thread = Thread(target=self.sample, daemon=True)
        self.thread.start()

    def sample(self):
        deadline = time.monotonic() + 180
        while not self.stop.wait(.025) and time.monotonic() < deadline:
            self.peak = max(self.peak, tree_rss(self.pid))
            self.samples += 1

    def finish(self):
        self.stop.set()
        self.thread.join()
        value = max(self.peak, tree_rss(self.pid))
        return dict(peak_bytes=value or None, baseline_bytes=self.baseline, memory_samples=self.samples + 1,
                    memory_scope="Dedicated browser tree, sampled total RSS (25 ms target; shared pages may repeat)")
