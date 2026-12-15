"""Drive a command-palette binary in an isolated pseudo-terminal."""

from __future__ import annotations

import fcntl
import os
import pty
import select
import signal
import struct
import termios
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
BINARY = REPO / "target" / "debug" / "herdr-command-palette"

# The manifest's 60-column popup, inside Herdr's border (docs/design.md §5).
COLUMNS = 58
ROWS = 20

CONTEXT = '{"focused_pane_id":"w1:p1","tab_id":"w1:t1","workspace_id":"w1"}'

# Generous because they bound a hang, not a wait: every wait below returns as
# soon as its condition holds, so a fast machine never spends them.
READY_TIMEOUT = 30.0
OUTCOME_TIMEOUT = 30.0
EXIT_TIMEOUT = 10.0

def write_stub(path: Path, body: str) -> Path:
    path.write_text(body)
    path.chmod(0o755)
    return path


def visible(painted: str) -> str:
    """The drawn text with the escape sequences positioning it removed, so an
    assertion can be made on what the user reads rather than on the cursor
    moves that put it there."""
    out = []
    i = 0
    while i < len(painted):
        if painted[i] == "\x1b":
            j = i + 1
            if j < len(painted) and painted[j] == "[":
                j += 1
                while j < len(painted) and not painted[j].isalpha():
                    j += 1
            i = j + 1
            continue
        out.append(painted[i])
        i += 1
    return "".join(out)


class Palette:
    def __init__(
        self,
        stub: Path,
        log: Path,
        errlog: Path,
        config: Path | None = None,
        extra_env: dict[str, str | None] | None = None,
        size: tuple[int, int] | None = None,
    ):
        env = dict(
            os.environ,
            HERDR_BIN_PATH=str(stub),
            HERDR_PLUGIN_ROOT=str(REPO),
            # Pinned into the scratch dir so a developer's own catalog and
            # ranking cannot change which entry this picks, or get written to.
            HERDR_PLUGIN_CONFIG_DIR=str(config or stub.parent / "config"),
            HERDR_PLUGIN_STATE_DIR=str(stub.parent / "state"),
            HERDR_PLUGIN_ID="command-palette",
            HERDR_PLUGIN_CONTEXT_JSON=CONTEXT,
            HERDR_STUB_LOG=str(log),
            TERM="xterm-256color",
        )
        # None removes a variable the caller's own environment would pass in.
        for key, value in (extra_env or {}).items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value

        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            # Off the pty because the distinction under test is drawn-in-the-pane
            # vs merely-printed, and a shared pty makes the second read as first.
            fileno = os.open(str(errlog), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            os.dup2(fileno, 2)
            os.execve(str(BINARY), [str(BINARY)], env)

        # Sized because a pty.fork() terminal starts at 0x0 and ratatui draws
        # nothing into an empty area — the palette would appear to render nothing.
        rows, columns = size or (ROWS, COLUMNS)
        fcntl.ioctl(
            self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0)
        )
        os.set_blocking(self.fd, False)
        self.painted = ""
        self.reaped = False

    def _pump(self, budget: float) -> bool:
        ready, _, _ = select.select([self.fd], [], [], budget)
        if not ready:
            return True
        try:
            chunk = os.read(self.fd, 65536)
        except OSError:
            return False
        if not chunk:
            return False
        self.painted += chunk.decode(errors="replace")
        return True

    def wait_for(self, needle: str, timeout: float) -> bool:
        """Searches everything drawn so far, not the current screen — so every
        `needle` used here must be one that cannot appear before the state it
        is taken to signal."""
        deadline = time.monotonic() + timeout
        while True:
            if needle in visible(self.painted):
                return True
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False
            if not self._pump(min(0.1, remaining)):
                return needle in visible(self.painted)

    def wait_until_squeezed(self, needle: str, timeout: float) -> bool:
        """Matches with all whitespace removed, because ratatui writes a row
        cell by cell and a wrap can fall mid-message: the words of a status line
        are never reliably contiguous in what the pty carries. `needle` must
        therefore be given already squeezed."""
        deadline = time.monotonic() + timeout
        while True:
            if needle in "".join(visible(self.painted).split()):
                return True
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False
            if not self._pump(min(0.1, remaining)):
                return needle in "".join(visible(self.painted).split())

    def wait_for_exit(self, timeout: float) -> int | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                self.reaped = True
                return os.waitstatus_to_exitcode(status)
            self._pump(0.1)
        return None

    def send(self, keys: bytes) -> None:
        try:
            os.write(self.fd, keys)
        except OSError:
            # Swallowed because the palette having already exited is itself a
            # result: what it drew is still asserted on by the caller.
            pass

    def close(self) -> None:
        """Escalates instead of waiting, because a child ignoring SIGHUP would
        otherwise hold this until the CI job's own timeout killed the run."""
        try:
            os.close(self.fd)
        except OSError:
            pass
        if self.reaped:
            return
        # Read before the parent dies: once it is reaped its pid can be recycled,
        # and `getpgid` would then name some unrelated process's group.
        group = self._group()

        self._signal(group, signal.SIGTERM)
        self._reap(2.0)
        # Sent whether or not the parent went, because a descendant that ignored
        # SIGTERM is precisely the process that outlives it.
        self._signal(group, signal.SIGKILL)
        self._reap(2.0)

    def _group(self) -> int | None:
        try:
            return os.getpgid(self.pid)
        except (ProcessLookupError, PermissionError):
            return None

    def _signal(self, group: int | None, sig: int) -> None:
        if group is None:
            return
        try:
            os.killpg(group, sig)
        except (ProcessLookupError, PermissionError):
            pass

    def _reap(self, timeout: float) -> None:
        if self.reaped:
            return
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                pid, _ = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                self.reaped = True
                return
            if pid:
                self.reaped = True
                return
            time.sleep(0.05)
