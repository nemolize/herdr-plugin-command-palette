#!/usr/bin/env python3
"""Drive the arrangement picker against a live Herdr server."""

from __future__ import annotations

import json
import os
import shlex
import sys
import tempfile
from pathlib import Path

import herdr_fixture as fixture
from palette_pty import BINARY, EXIT_TIMEOUT, OUTCOME_TIMEOUT, READY_TIMEOUT, Palette, visible, write_stub


def main() -> int:
    if fixture.HERDR is None or not BINARY.is_file():
        print("Run `just fetch-herdr` and `cargo build` first.", file=sys.stderr)
        return 1
    for key in (
        "HERDR_ENV", "HERDR_SOCKET_PATH", "HERDR_CONFIG_PATH",
        "HERDR_WORKSPACE_ID", "HERDR_TAB_ID", "HERDR_PANE_ID",
    ):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory(prefix="arrange-", dir="/tmp") as directory:
        home = Path(directory)
        server = fixture.start_server_and_await_readiness(home)
        try:
            verify_arrangements(home)
        finally:
            fixture.herdr("server", "stop", home=home)
            server.wait(timeout=10)
    print(f"Layout, focus, terminals and recovery verified on Herdr {fixture.running_herdr_version()}")
    return 0


def verify_arrangements(home: Path) -> None:
    def call(*args: str) -> dict:
        return json.loads(fixture.herdr(*args, home=home).stdout)["result"]

    call("workspace", "create", "--cwd", str(home))
    origin = next(p for p in call("pane", "list")["panes"] if p["focused"])
    a, tab, workspace = (origin[key] for key in ("pane_id", "tab_id", "workspace_id"))
    call("tab", "rename", tab, "Original tab")
    call("tab", "create", "--workspace", workspace, "--no-focus")

    def split(pane: str, ratio: str = "0.5") -> str:
        return call(
            "pane", "split", "--pane", pane, "--direction", "right", "--ratio", ratio, "--focus"
        )["pane"]["pane_id"]

    def layout() -> dict:
        return call("pane", "layout", "--pane", a)["layout"]

    def tabs() -> list[tuple[str, str]]:
        return [(t["tab_id"], t["label"]) for t in call("tab", "list", "--workspace", workspace)["tabs"]]

    def terminals() -> dict[str, tuple[str, int]]:
        identities = {}
        for row in call("pane", "list", "--workspace", workspace)["panes"]:
            if row["tab_id"] != tab:
                continue
            pane = row["pane_id"]
            pid = call("pane", "process-info", "--pane", pane)["process_info"]["shell_pid"]
            assert isinstance(pid, int) and pid > 0, (pane, pid)
            identities[pane] = (row["terminal_id"], pid)
        return identities

    wrapper = shlex.join([fixture.HERDR, "--session", fixture.SESSION])
    def choose(label: str, focus: str, lost_move: int = 0, cancel: bool = False,
               switch_to: str | None = None, other_tab: str | None = None,
               no_confirmation: bool = False, switch_after_parking: str | None = None,
               close_before_moving: str | None = None) -> None:
        body = ""
        if lost_move:
            body = f"""if [ "$1 $2" = "pane move" ]; then
    count=0
    if [ -f moves-{lost_move} ]; then read -r count < moves-{lost_move}; fi
    count=$((count+1))
    printf '%s\n' "$count" > moves-{lost_move}
    if [ "$count" = {lost_move} ]; then
        {wrapper} "$@" >/dev/null || exit $?
        : > reply-lost-{lost_move}
        printf '%s\n' 'lost move reply' >&2
        exit 1
    fi
fi
"""
        if switch_after_parking:
            body = f"""if [ "$1 $2 $4" = "pane move --new-tab" ]; then
    {wrapper} "$@" > parked-reply || exit $?
    {wrapper} tab focus {shlex.quote(switch_after_parking)} >/dev/null || exit $?
    cat parked-reply
    exit
fi
"""
        if close_before_moving:
            body = f"""if [ "$1 $2 $3" = "pane list --workspace" ] && [ ! -f closed-tab ]; then
    {wrapper} tab close {shlex.quote(close_before_moving)} >/dev/null || exit $?
    : > closed-tab
fi
"""
        stub = write_stub(home / "arrange-herdr", f"#!/bin/sh\ncd {shlex.quote(str(home))} || exit 1\n"
                          + body + f'exec {wrapper} "$@"\n')
        palette = Palette(stub, home / "unused.log", home / "stderr", extra_env={
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home),
            "HERDR_PLUGIN_CONTEXT_JSON": json.dumps({
                "focused_pane_id": focus, "tab_id": other_tab or tab, "workspace_id": workspace,
            }),
        })
        try:
            assert palette.wait_until_squeezed("Splitpane:right", READY_TIMEOUT), visible(palette.painted)
            palette.send(b"arrange panes\r")
            assert palette.wait_until_squeezed("".join(label.split()), OUTCOME_TIMEOUT), visible(palette.painted)
            if switch_to:
                call("tab", "focus", switch_to)
            palette.send(label.lower().encode() + b"\r")
            if switch_to:
                assert palette.wait_until_squeezed("Theoriginaltabisinactive.", OUTCOME_TIMEOUT), visible(palette.painted)
                assert call("tab", "get", switch_to)["tab"]["focused"]
                return
            if close_before_moving:
                assert palette.wait_until_squeezed(
                    "Thetabisnowfirstinitsworkspace.", OUTCOME_TIMEOUT
                ), visible(palette.painted)
                return
            confirm = other_tab is None and not no_confirmation
            if confirm:
                assert palette.wait_until_squeezed(
                    "automaticnameandbasedirectorymaychange.", OUTCOME_TIMEOUT
                ), visible(palette.painted)
            if cancel:
                palette.send(b"\r\x1b")
                assert palette.wait_for_exit(EXIT_TIMEOUT) == 0, visible(palette.painted)
                return
            if confirm:
                palette.send(b"\x1b[B\r")
            if lost_move or switch_after_parking:
                assert palette.wait_until_squeezed("Originallayoutisinplace.", OUTCOME_TIMEOUT), visible(palette.painted)
                marker = f"reply-lost-{lost_move}" if lost_move else "parked-reply"
                assert (home / marker).is_file()
            else:
                assert palette.wait_for_exit(EXIT_TIMEOUT) == 0, visible(palette.painted)
        finally:
            palette.close()

    original_tabs = tabs()
    b = split(a, ratio="0.7")
    two_terminals = terminals()
    original_two = layout()
    choose("Side by side", b, no_confirmation=True)
    assert layout() == original_two and terminals() == two_terminals
    choose("Stacked", b, cancel=True)
    assert layout() == original_two and tabs() == original_tabs
    other_tab = next(tab_id for tab_id, _ in original_tabs if tab_id != tab)
    choose("Stacked", b, switch_to=other_tab)
    assert layout() == original_two and tabs() == original_tabs
    call("tab", "focus", tab)
    choose("Side by side", b, switch_to=other_tab)
    assert layout() == original_two and tabs() == original_tabs
    call("tab", "focus", tab)
    sibling = home / "second-workspace"
    sibling.mkdir()
    unrelated_tab = call(
        "workspace", "create", "--cwd", str(sibling), "--no-focus"
    )["tab"]["tab_id"]
    choose("Stacked", b, switch_to=unrelated_tab)
    assert layout() == original_two and tabs() == original_tabs
    call("tab", "focus", tab)
    call("pane", "focus", "--pane", b, "--direction", "left")
    focused_anchor = layout()
    assert focused_anchor["focused_pane_id"] == a, focused_anchor
    choose("Stacked", a, switch_after_parking=other_tab)
    assert call("tab", "get", other_tab)["tab"]["focused"]
    assert layout() == focused_anchor and terminals() == two_terminals and tabs() == original_tabs
    call("tab", "focus", tab)
    call("pane", "focus", "--pane", a, "--direction", "right")
    choose("Stacked", b)
    two = layout()
    assert two["splits"][0]["direction"] == "down" and two["focused_pane_id"] == b, two
    assert terminals() == two_terminals and tabs() == original_tabs
    choose("Side by side", b)
    two = layout()
    assert two["splits"][0]["direction"] == "right" and two["focused_pane_id"] == b, two
    assert terminals() == two_terminals and tabs() == original_tabs
    c = split(b)

    three_terminals = terminals()
    expected = [
        ("Three columns", "right", "right", False, 1 / 3),
        ("Three rows", "down", "down", False, 1 / 3),
        ("Two stacked on the left", "right", "down", True, 0.5),
        ("Two stacked on the right", "right", "down", False, 0.5),
        ("Two side by side on the bottom", "down", "right", False, 0.5),
        ("Two side by side on top", "down", "right", True, 0.5),
    ]
    for label, root_direction, child_direction, first_child, ratio in expected:
        choose(label, c)
        three = layout()
        outer, inner = three["splits"]
        assert (outer["direction"], inner["direction"]) == (root_direction, child_direction), three
        coordinate = "x" if root_direction == "right" else "y"
        assert (outer["rect"][coordinate] == inner["rect"][coordinate]) == first_child, three
        assert abs(outer["ratio"] - ratio) < 1e-6 and inner["ratio"] == 0.5, three
        assert ([p["pane_id"] for p in three["panes"]], three["focused_pane_id"]) == ([a, b, c], c), three
        assert terminals() == three_terminals and tabs() == original_tabs

    original = layout()
    for lost_move in (1, 3):
        choose("Three columns", c, lost_move=lost_move)
        assert layout() == original, layout()
        assert terminals() == three_terminals and tabs() == original_tabs

    call("tab", "focus", other_tab)
    d = next(p for p in call("pane", "list")["panes"] if p["focused"])["pane_id"]
    e = split(d)
    choose("Stacked", e, other_tab=other_tab)
    second = call("pane", "layout", "--pane", e)["layout"]
    assert second["splits"][0]["direction"] == "down" and second["focused_pane_id"] == e, second
    assert layout() == original and tabs() == original_tabs
    choose("Side by side", e, other_tab=other_tab, close_before_moving=tab)
    assert call("pane", "layout", "--pane", e)["layout"] == second
    assert [tab_id for tab_id, _ in tabs()] == [other_tab]


if __name__ == "__main__":
    sys.exit(main())
