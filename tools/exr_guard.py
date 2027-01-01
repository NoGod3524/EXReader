# SPDX-License-Identifier: MIT
"""EXReader background command supervisor. No daemon, external packages or scheduled tasks."""

import argparse
import contextlib
import errno
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import stat
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from exr_process import Tree

ROOT = HERE.parent
GIB = 1 << 30
TRIM_CACHE = 10 * GIB
MAX_CACHE = 15 * GIB
MIN_FREE = 50 * GIB
KEEP_REPORTS = 12
REPORT_FILES = 16
REPORT_BYTES = 2 << 20
SCHEMA = "EXReader.guard.v1"
PENDING_SCHEMA = SCHEMA + ".pending"
REPORT_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,90}\.json")
ID = re.compile("[0-9a-f]{16}")
AGENT = re.compile("[A-Za-z0-9][A-Za-z0-9._-]{0,47}")
LINK_FLAGS = stat.FILE_ATTRIBUTE_REPARSE_POINT | stat.FILE_ATTRIBUTE_OFFLINE


class GuardError(RuntimeError):
    pass


def default_home():
    if os.name == "nt":
        base = Path(os.environ["LOCALAPPDATA"])
    else:
        base = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    if not base.is_absolute():
        raise GuardError("Absolute local cache directory required")
    return base / "EXReader-guard" / "v1"


def checked(path, *, directory=True):
    s = path.lstat()
    if (stat.S_ISLNK(s.st_mode) or getattr(s, "st_file_attributes", 0) & LINK_FLAGS or
            not (stat.S_ISDIR(s.st_mode) if directory else stat.S_ISREG(s.st_mode))):
        raise GuardError(f"Unsafe path, left untouched: {path}")
    if not directory and s.st_nlink != 1:
        raise GuardError(f"Unexpected linked file, left untouched: {path}")
    return s


def checked_root(path):
    checked(path)
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise GuardError(f"Untrusted directory: {path}")


def usage(path, *, disposable=False, heartbeat=None):
    """Retry a complete measurement if Windows is still unlinking an entry."""
    # Another job may be removing its entire QA tree while we measure it.
    # Windows can keep that directory delete-pending for several polls.
    delays = iter((.01, .02, .04, .08, .16, .25, .25, .25))
    while True:
        try:
            return _usage_once(path, disposable=disposable, heartbeat=heartbeat)
        except OSError as exc:
            # A delete-pending directory (e.g. rustc's rmeta*) can report
            # access denied or a sharing violation before it disappears.
            # Start over to revalidate the tree and discard partial totals.
            if getattr(exc, "winerror", None) not in (5, 32, 33):
                raise
            delay = next(delays, None)
            if delay is None:
                raise
            if heartbeat:
                heartbeat(0)
            time.sleep(delay)


def _usage_once(path, *, disposable, heartbeat):
    """Never follow symlinks or descend through an offline directory or mount."""
    try:
        root_stat = checked(path)
    except FileNotFoundError:
        return 0
    todo = [path]
    size, entries = 0, 0
    while todo:
        current = todo.pop()
        if heartbeat:
            heartbeat(size)
        try:
            with os.scandir(current) as files:
                for entry in files:
                    entries += 1
                    if heartbeat and entries % 256 == 0:
                        heartbeat(size)
                    try:
                        s = entry.stat(follow_symlinks=False)
                    except FileNotFoundError:
                        continue
                    if (stat.S_ISLNK(s.st_mode) or
                            getattr(s, "st_file_attributes", 0) & LINK_FLAGS or
                            (disposable and entry.name.lower() in {".git", ".hg", ".svn"})):
                        raise GuardError(f"Protected entry, left untouched: {entry.path}")
                    if stat.S_ISDIR(s.st_mode):
                        if os.name != "nt" and s.st_dev != root_stat.st_dev:
                            raise GuardError(f"Nested mount: {entry.path}")
                        todo.append(entry.path)
                    elif stat.S_ISREG(s.st_mode):
                        size += s.st_size
                    else:
                        raise GuardError(f"Unknown file type: {entry.path}")
        except FileNotFoundError:
            # Cargo frequently renames and deletes intermediate directories.
            continue
    return size


def atomic_json(path, data):
    tmp = path.with_suffix(".writing")
    f = tmp.open("x", encoding="utf-8")
    try:
        with f:
            json.dump(data, f, ensure_ascii=False, separators=(",", ":"))
            f.flush()
            os.fsync(f.fileno())
        tmp.replace(path)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def read_json(path, maximum=16384):
    if checked(path, directory=False).st_size > maximum:
        raise GuardError(f"Oversize metadata: {path}")
    with path.open(encoding="utf-8") as f:
        return json.load(f)


class Lock:
    """Kernel lock, automatically released on a crash. Never trust a PID alone."""

    def __init__(self, path):
        self.path, self.file = path, None

    def acquire(self, timeout=0):
        if os.path.lexists(self.path):
            checked(self.path, directory=False)
        f = self.path.open("a+b", buffering=0)
        try:
            if f.tell() == 0:
                f.write(b"0")
            deadline = time.monotonic() + timeout
            while True:
                f.seek(0)
                try:
                    if os.name == "nt":
                        import msvcrt
                        msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
                    else:
                        import fcntl
                        fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                    self.file = f
                    return True
                except OSError as exc:
                    if exc.errno not in (errno.EAGAIN, errno.EACCES, errno.EDEADLK):
                        raise
                    if time.monotonic() >= deadline:
                        f.close()
                        return False
                    time.sleep(0.04)
        except BaseException:
            f.close()
            raise

    def close(self):
        if self.file:
            self.file.close()
            self.file = None


def identity(path):
    s = checked(path)
    return [s.st_dev, s.st_ino]


def remove_owned(path, expected):
    # Verify the *entire* tree before the first deletion. Re-check the actual
    # directory identity on each retry. Do not chmod hard-linked sources.
    def on_error(func, filename, exc_info):
        exc = exc_info[1]
        p = Path(filename)
        if os.name == "nt" and isinstance(exc, PermissionError) and p.is_file():
            checked(p, directory=False)
            if p.resolve(strict=True).is_relative_to(path) and not os.access(p, os.W_OK):
                p.chmod(stat.S_IWRITE | stat.S_IREAD)
                func(filename)
                return
        raise exc

    for attempt in range(6):
        checked_root(path)
        if identity(path) != expected:
            raise GuardError(f"Run directory was replaced: {path}")
        usage(path, disposable=True)
        try:
            shutil.rmtree(path, onerror=on_error)
            return
        except OSError:
            if attempt == 5:
                raise
            time.sleep(0.10 * (attempt + 1))


def report_size(data):
    return len(json.dumps(data, ensure_ascii=False).encode("utf-8"))


def collect_reports(folder):
    """Only explicit small JSON results survive. Never copy logs or arbitrary paths."""
    if not os.path.lexists(folder):
        return {}
    checked_root(folder)
    remaining = REPORT_BYTES
    result = {}
    for path in sorted(folder.glob("*.json")):
        if len(result) >= REPORT_FILES:
            break
        if not REPORT_NAME.fullmatch(path.name):
            continue
        s = checked(path, directory=False)
        if s.st_size > remaining:
            continue
        try:
            data = read_json(path, remaining)
            length = report_size(data)
        except (UnicodeError, ValueError, RecursionError):
            continue
        if length <= remaining:
            result[path.name] = data
            remaining -= length
    return result


class Store:
    """The machine-local pool is shared by the C++ and Rust worktrees and agents."""

    def __init__(self, home=None, root=ROOT):
        self.home = home or default_home()
        self.root = Path(root).resolve()
        self.runs = self.home / "runs"
        self.leases = self.home / "leases"
        self.reports = self.home / "reports"
        self._roots = set()
        self._refresh = 0

    def worktrees(self):
        # Worktrees share the budget even when the launcher was invoked from
        # a different branch. A registered QA copy is already in the pool.
        if time.monotonic() >= self._refresh:
            roots = {self.root}
            if (self.root / ".git").exists():
                listing = subprocess.check_output(
                    ["git", "--no-optional-locks", "-C", str(self.root),
                     "worktree", "list", "--porcelain", "-z"], timeout=8)
                for record in listing.split(b"\0"):
                    if record.startswith(b"worktree "):
                        p = Path(record[9:].decode("utf-8", errors="surrogateescape"))
                        if p.is_absolute() and p.is_dir() and not p.is_relative_to(self.runs):
                            roots.add(p.resolve())
            self._roots = roots
            self._refresh = time.monotonic() + 30
        return self._roots

    def check_dirs(self, create):
        for path in (self.home.parent, self.home, self.runs, self.leases, self.reports):
            if create:
                path.mkdir(mode=0o700, parents=True, exist_ok=True)
            checked_root(path)

    @contextlib.contextmanager
    def exclusive(self):
        self.check_dirs(True)
        lock = Lock(self.home / "pool.lock")
        if not lock.acquire(60):
            raise GuardError("Busy EXReader cache. Try again when cleanup completes.")
        try:
            yield
        finally:
            lock.close()

    def lease(self, key):
        if not ID.fullmatch(key):
            raise GuardError("Invalid EXReader run ID")
        return Lock(self.leases / (key + ".lock"))

    def info(self, key):
        path = self.runs / key
        if not ID.fullmatch(key):
            raise GuardError(f"Unregistered directory, left untouched: {path}")
        data = read_json(self.leases / (key + ".json"))
        if (not isinstance(data, dict) or data.get("schema") != SCHEMA or
                data.get("id") != key or not AGENT.fullmatch(data.get("agent", "")) or
                not re.fullmatch("[0-9a-f]{32}", data.get("token", ""))):
            raise GuardError(f"Invalid ownership metadata: {path}")
        if os.path.lexists(path):
            checked_root(path)
            if data.get("directory") != identity(path):
                raise GuardError(f"Replaced run, left untouched: {path}")
        return data

    def free_space(self):
        volumes = [self.root, self.home if self.home.exists() else self.root]
        if os.name == "nt":
            volumes.append(Path("C:/"))
        return min(shutil.disk_usage(d).free for d in volumes)

    def snapshot(self, live=False):
        # Non-owned outputs count against the budget but are never removed.
        legacy = 0
        next_check = 0

        def heartbeat(partial):
            nonlocal next_check
            now = time.monotonic()
            if now >= next_check or legacy + partial >= MAX_CACHE:
                self.enforce(dict(free=self.free_space(), cache=legacy + partial))
                next_check = now + 0.25

        check = heartbeat if live else None
        roots = self.worktrees()
        for repo in roots:
            for item in ("rust/target", "target", "build", "out", "rust/wasm/pkg"):
                path = repo / item
                if os.path.lexists(path):
                    checked_root(path)
                    legacy += usage(path, heartbeat=check)
        managed = usage(self.runs, heartbeat=check)
        free = self.free_space()
        return {"free": free, "managed": managed, "other_builds": legacy,
                "worktrees": len(roots), "cache": managed + legacy}

    def enforce(self, sample):
        if sample["free"] < MIN_FREE:
            raise GuardError(f"Free disk {sample['free']/GIB:.2f} GiB below {MIN_FREE/GIB:g} GiB")
        if sample["cache"] >= MAX_CACHE:
            raise GuardError(f"Total build cache {sample['cache']/GIB:.2f} GiB reached "
                             f"{MAX_CACHE/GIB:g} GiB. Unowned files are not auto-deleted.")

    def prepare(self, agent):
        if not AGENT.fullmatch(agent):
            raise GuardError("Use a short agent label, not a command or prompt")
        with self.exclusive():
            self.recover()
            before = self.snapshot()
            self.enforce(before)
            key = secrets.token_hex(8)
            lease = self.lease(key)
            if not lease.acquire():
                raise GuardError("Run ID collision")
            path = self.runs / key
            try:
                path.mkdir(mode=0o700)
                data = dict(schema=SCHEMA, id=key, agent=agent, token=secrets.token_hex(16),
                            directory=identity(path), started=time.time(), supervisor=os.getpid(),
                            before=before)
                atomic_json(self.leases / (key + ".json"), data)
                for name in ("target", "tmp", "qa", "reports"):
                    (path / name).mkdir()
                return data, lease
            except BaseException:
                lease.close()
                raise

    def child_env(self, data):
        path = self.runs / data["id"]
        env = dict(os.environ)
        target, tmp = str(path / "target"), str(path / "tmp")
        env.update(EXR_RUN_DIR=str(path), EXR_RUN_TOKEN=data["token"], EXR_AGENT=data["agent"],
                   EXR_QA_DIR=str(path / "qa"), EXR_REPORT_DIR=str(path / "reports"),
                   CARGO_TARGET_DIR=target, CARGO_BUILD_TARGET_DIR=target, CARGO_INCREMENTAL="0",
                   TEMP=tmp, TMP=tmp, TMPDIR=tmp, PYTHONDONTWRITEBYTECODE="1",
                   PIP_CACHE_DIR=str(path / "pip"), npm_config_cache=str(path / "npm"))
        # Never inherit an independent external Cargo intermediate-build directory.
        env.pop("CARGO_BUILD_BUILD_DIR", None)
        env.pop("CARGO_BUILD_DIR", None)
        return env

    def validated_run(self):
        value = os.environ.get("EXR_RUN_DIR")
        if not value:
            return None
        self.check_dirs(False)
        path = Path(value)
        key = path.name
        if path != self.runs / key or not path.is_dir():
            raise GuardError("Unregistered run directory")
        data = self.info(key)
        if (os.environ.get("EXR_RUN_TOKEN") != data["token"] or
                Path(os.environ.get("CARGO_TARGET_DIR", "")) != path / "target"):
            raise GuardError("Invalid EXReader build environment")
        lock = self.lease(key)
        if lock.acquire():
            lock.close()
            raise GuardError("EXReader supervisor has exited")
        return path

    def _read_receipt(self, path, data):
        """Only resume a bounded receipt belonging to this registered run."""
        try:
            receipt = read_json(path, REPORT_BYTES + 65536)
            if (not isinstance(receipt, dict) or
                    receipt.get("schema") not in (SCHEMA, PENDING_SCHEMA) or
                    any(receipt.get(k) != data[k] for k in ("id", "agent", "started", "before"))):
                raise GuardError(f"Unverified receipt: {path}")
            if receipt["schema"] == PENDING_SCHEMA and receipt.get("directory") != data["directory"]:
                raise GuardError(f"Replaced run receipt: {path}")
            reports = receipt.get("reports")
            size = receipt.get("removed_bytes")
            if (type(size) is not int or size < 0 or not isinstance(reports, dict) or
                    len(reports) > REPORT_FILES or any(not REPORT_NAME.fullmatch(k) for k in reports) or
                    sum(report_size(v) for v in reports.values()) > REPORT_BYTES):
                raise GuardError(f"Invalid receipt contents: {path}")
            return receipt
        except (ValueError, RecursionError) as exc:
            raise GuardError(f"Invalid receipt: {path}") from exc

    def _record(self, data, status, code, size, peak, kept, after):
        key = data["id"]
        if after["free"] < MIN_FREE or after["cache"] >= MAX_CACHE:
            status, code = "blocked", 125
        peak = max(peak, size, after["cache"])
        receipt = dict(schema=SCHEMA, id=key, agent=data["agent"], started=data["started"],
                       finished=time.time(), status=status, exit_code=code,
                       before=data["before"], peak_cache=peak, removed_bytes=size,
                       after=after, free_delta=after["free"] - data["before"]["free"],
                       reports=kept)
        atomic_json(self.reports / (key + ".json"), receipt)
        records = []
        for p in self.reports.glob("*.json"):
            if not ID.fullmatch(p.stem):
                continue
            if p.stem != key and os.path.lexists(self.leases / (p.stem + ".json")):
                continue
            checked(p, directory=False)
            records.append((p.stat().st_mtime_ns, p))
        for _, old in sorted(records, reverse=True)[KEEP_REPORTS:]:
            doc = read_json(old, REPORT_BYTES + 65536)
            if doc.get("schema") == SCHEMA and doc.get("id") == old.stem:
                old.unlink()
        return receipt

    def retire(self, key, status, code=None, peak=0):
        # Caller owns both the pool lock and the per-job lease.
        data = self.info(key)
        path = self.runs / key
        lease = self.leases / (key + ".json")
        report = self.reports / (key + ".json")
        kept, size = {}, 0
        present = os.path.lexists(path)
        if os.path.lexists(report):
            receipt = self._read_receipt(report, data)
            if receipt["schema"] == SCHEMA:
                after = receipt.get("after")
                if (present or not isinstance(after, dict) or
                        any(type(after.get(k)) is not int for k in ("free", "cache")) or
                        type(receipt.get("free_delta")) is not int):
                    raise GuardError(f"Inconsistent completed receipt: {report}")
                lease.unlink()
                return receipt
            kept, size = receipt["reports"], receipt["removed_bytes"]
        elif present:
            size = usage(path, disposable=True)
            kept = collect_reports(path / "reports")
            if kept:
                # Preserve selected reports before deleting their only copies.
                # A retry can finish the same receipt even after partial removal.
                atomic_json(report, dict(schema=PENDING_SCHEMA, id=key, agent=data["agent"],
                                         started=data["started"], before=data["before"],
                                         directory=data["directory"], removed_bytes=size, reports=kept))
        if present:
            remove_owned(path, data["directory"])
            if os.path.lexists(path):
                raise GuardError(f"Cache removal incomplete: {path}")
        after = self.snapshot()
        receipt = self._record(data, status, code, size, peak, kept, after)
        lease.unlink()
        return receipt

    def recover(self):
        # Only registered runs with an unlocked lease are candidates. Never
        # infer ownership from timestamps, a PID, a directory name or a glob.
        keys = {p.name for p in self.runs.iterdir()}
        keys.update(p.stem for p in self.leases.glob("*.json"))
        count = 0
        for key in sorted(keys):
            lock = self.lease(key)
            if not lock.acquire():
                continue
            try:
                data = self.info(key)
                if os.name != "nt" and data.get("group"):
                    try:
                        os.killpg(data["group"], 0)
                    except ProcessLookupError:
                        pass
                    else:
                        raise GuardError(f"Detached child still alive for {key}. Files preserved.")
                self.retire(key, "recovered")
                count += 1
            finally:
                lock.close()
            lock.path.unlink(missing_ok=True)
        return count

    def finish(self, data, lease, status, code, peak):
        try:
            with self.exclusive():
                record = self.retire(data["id"], status, code, peak)
                lease.close()
                lease.path.unlink(missing_ok=True)
                return record
        finally:
            lease.close()


def tool_run(output=None):
    """Check a directly invoked build helper without changing ordinary manual usage."""
    path = Store().validated_run()
    if path is None:
        if any(os.environ.get(k) for k in ("CODEX_THREAD_ID", "CODEX_SESSION_ID", "CLAUDECODE",
                                           "CLAUDE_CODE_ENTRYPOINT", "GEMINI_CLI", "AGY_AGENT",
                                           "ANTIGRAVITY_AGENT", "EXR_AGENT")):
            raise SystemExit("Use python -I -B tools/exr_guard.py run --agent NAME -- COMMAND")
        return None
    if output is not None and not Path(output).resolve().is_relative_to(path):
        raise SystemExit("Keep generated files inside EXR_RUN_DIR. Use EXR_REPORT_DIR for reports.")
    return path


def check_command(argv, directory):
    """A direct invocation may not override the supervised target with a legacy path."""
    if not argv:
        raise GuardError("Expected a command after --")
    program = Path(argv[0]).stem.lower()
    for i, arg in enumerate(argv):
        if arg == "--target-dir" or arg.startswith("--target-dir="):
            value = arg.split("=", 1)[1] if "=" in arg else (argv + [""])[i + 1]
            if not value or not Path(value).resolve().is_relative_to(directory):
                raise GuardError("Use CARGO_TARGET_DIR or an isolated directory inside EXR_RUN_DIR")
        if re.search(r"build\.(target-dir|build-dir)\s*=", arg, re.I) and (
                i and argv[i - 1] == "--config" or arg.startswith("--config=")):
            raise GuardError("Do not override the managed Cargo output location")
    if program in ("cmake", "ctest") and not any(
            x in argv for x in ("--help", "--version", "-E", "-P", "--install")):
        flag = "--test-dir" if program == "ctest" else "--build" if "--build" in argv else "-B"
        outputs = []
        for i, item in enumerate(argv[1:], 1):
            if item == flag:
                outputs.append((argv + [""])[i + 1])
            elif flag == "-B" and item.startswith("-B"):
                outputs.append(item[2:])
        if not outputs:
            outputs.append(".")
        if not all(x and Path(x).resolve().is_relative_to(directory) for x in outputs):
            raise GuardError("Run CMake and CTest in a script using EXR_QA_DIR for the build tree")


def trim_tests(path, cache, job):
    """Only prune idle, reproducible Windows test executables and their symbols."""
    if cache < TRIM_CACHE or os.name != "nt":
        return 0
    cutoff = time.time() - 120
    removed = sum(_trim_profile(path, profile, job, cutoff) for profile in ("debug", "release"))
    if removed:
        print(f"[EXReader] trimmed {removed/GIB:.3f} GiB of test outputs", file=sys.stderr, flush=True)
    return removed


def _trim_profile(path, profile, job, cutoff):
    import msvcrt
    build = path / "target" / profile
    deps = build / "deps"
    lock = build / ".cargo-lock"
    removed = 0
    # Never truncate Cargo's lock file. Closing this handle releases the lock.
    try:
        # Cargo can remove the profile between the existence and identity checks.
        if not lock.exists() or not deps.is_dir():
            return 0
        for folder in (path, path / "target", build, deps):
            checked_root(folder)
        checked(lock, directory=False)
        with lock.open("r+b", buffering=0) as handle:
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            # Cargo can drop its build lock while it is still starting tests.
            # Check the job under that lock so a new build cannot race the scan.
            if job is None or job.may_run({"cargo.exe", "cargo-nextest.exe"}):
                return 0
            for exe in deps.glob("*.exe"):
                if not re.fullmatch(r"[\w-]+-[0-9a-f]{16}", exe.stem):
                    continue
                for item in (exe, exe.with_suffix(".pdb")):
                    if not item.exists():
                        continue
                    info = item.lstat()
                    # Cargo can hard-link ordinary binaries to the profile root.
                    if info.st_nlink != 1 or info.st_mtime >= cutoff:
                        break
                    checked(item, directory=False)
                    try:
                        item.unlink()
                    except PermissionError:
                        break
                    removed += info.st_size
    except (FileNotFoundError, PermissionError):
        pass
    return removed


def run(store, agent, argv):
    data, lease = store.prepare(agent)
    key = data["id"]
    path = store.runs / key
    code, peak, state = 125, data["before"]["cache"], "failed"
    tree = None
    try:
        check_command(argv, path)
        tree = Tree()
        pid = tree.start(argv, store.child_env(data))
        if os.name != "nt":
            data["group"] = pid
            atomic_json(store.leases / (key + ".json"), data)
        print(f"[EXReader] {agent} {key} | {path} | "
              f"{peak/GIB:.2f} GiB cached, {data['before']['free']/GIB:.2f} GiB free",
              file=sys.stderr, flush=True)
        store.enforce(dict(free=store.free_space(), cache=peak))
        tree.release(path)
        next_trim = 0
        while True:
            # Check once more even for a command shorter than a single poll.
            sample = store.snapshot(live=True)
            peak = max(peak, sample["cache"])
            store.enforce(sample)
            if sample["cache"] >= TRIM_CACHE and time.monotonic() >= next_trim:
                store.info(key)
                trim_tests(path, sample["cache"], tree.job)
                next_trim = time.monotonic() + 15
            if tree.proc.poll() is not None:
                sample = store.snapshot(live=True)
                peak = max(peak, sample["cache"])
                store.enforce(sample)
                code = tree.proc.returncode
                state = "ok" if code == 0 else "failed"
                break
            try:
                tree.proc.wait(timeout=0.25)
            except subprocess.TimeoutExpired:
                pass
    except KeyboardInterrupt:
        code, state = 130, "cancelled"
    except GuardError as exc:
        state = "blocked"
        print(f"[EXReader] {exc}", file=sys.stderr)
    finally:
        try:
            if tree:
                tree.close()
        except BaseException:
            lease.close()
            raise
        record = store.finish(data, lease, state, code, peak)
        after = record["after"]
        print(f"[EXReader] {state} | removed {record['removed_bytes']/GIB:.3f} GiB | "
              f"{after['cache']/GIB:.2f} GiB cached | {after['free']/GIB:.2f} GiB free | "
              f"delta {record['free_delta']/GIB:+.3f} GiB | {store.reports / (key + '.json')}",
              file=sys.stderr)
        store.enforce(after)
    return code


def main(args=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest="action", required=True)
    child = sub.add_parser("run", help="Supervise a foreground process and its children")
    child.add_argument("--agent", required=True, help="Short agent or task name")
    child.add_argument("argv", nargs=argparse.REMAINDER)
    sub.add_parser("status", help="Inspect disk usage without creating a job")
    sub.add_parser("reap", help="Reclaim registered, inactive runs only")
    hook = sub.add_parser("hook", help="Project PreToolUse policy")
    hook.add_argument("host", choices=("codex", "claude", "agy"))
    args = cli.parse_args(args)
    if args.action == "hook":
        from exr_policy import pre_tool
        return pre_tool(args.host, Store)
    store = Store()
    if args.action == "run":
        if len(args.argv) < 2 or args.argv[0] != "--":
            cli.error("Use run --agent NAME -- COMMAND [ARGS...]")
        return run(store, args.agent, args.argv[1:])
    if args.action == "reap":
        with store.exclusive():
            print(f"Recovered {store.recover()} inactive runs", file=sys.stderr)
    if store.home.exists():
        store.check_dirs(False)
    sample = store.snapshot()
    jobs = sorted(p.name for p in store.runs.iterdir()) if store.runs.exists() else []
    print(json.dumps(dict(home=str(store.home), trim_cache=TRIM_CACHE, max_cache=MAX_CACHE, min_free=MIN_FREE,
                          registered=jobs, **sample), indent=2))
    store.enforce(sample)
    return 0


def interrupt(signum, frame):
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupt)
    try:
        sys.exit(main())
    except (GuardError, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"[EXReader] Guard refused or cleanup incomplete: {error}", file=sys.stderr)
        sys.exit(125)
