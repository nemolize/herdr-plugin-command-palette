# herdr-plugin-command-palette

Fuzzy-search and run Herdr's own commands, plugin actions, and session targets —
from a popup over the session.

```
┌ Command Palette ───────────────────────────┐
│ > split                                    │
│ ▸ Split pane: right                        │
│   Split pane: down                         │
│                                            │
│ 2/24 ⋅ esc to close                        │
└────────────────────────────────────────────┘
```

## Why another palette

At least four palette plugins already exist for Herdr. This one covers two gaps
those cannot reach from where they sit:

- **Herdr's own commands are in the list.** `herdr plugin action list` enumerates
  *plugin* actions only — no API enumerates splitting a pane, zooming, moving a
  tab. Every other palette is therefore a launcher for other plugins. This one
  carries a catalog of built-ins (`herdr/catalog.toml`) so both kinds of entry
  appear in the same search.
- **Termux is supported.** Herdr runs on Termux and a phone is exactly where a
  keyboard-driven palette beats hunting for a keybinding, but no other plugin
  ships an Android build. This one does.

## Install

```sh
herdr plugin install nemolize/herdr-plugin-command-palette
```

No toolchain needed: the install step fetches a prebuilt binary for your host
from the matching GitHub Release. Five assets are published — macOS arm64 and
x86_64, Linux arm64 and x86_64, and **Android arm64 for Termux**.

Termux takes a different asset from ARM Linux, and the script picks it by
platform rather than architecture: a generic Linux build runs on Termux but
silently loses DNS and user lookup, so `aarch64` alone is not enough to decide.
If no asset matches your host the install fails loudly rather than registering a
plugin with no working binary.

Requires **herdr 0.8.2 or newer**.

## Bind a key — required, and not otherwise discoverable

A plugin cannot declare its own keybinding; there is no `[[keys]]` table in the
manifest. Add one to your `config.toml`:

```toml
[[keys.command]]
key = "prefix+ctrl+p"
type = "plugin_action"
command = "command-palette.open"
description = "Command palette"
```

Then `herdr server reload-config`, or press `prefix+shift+r`.

**`type = "plugin_action"` does not appear in `herdr --default-config`.** It
exists in the binary and shipped plugins use it, but reading the documented
config will not lead you to it — which is why this section is here rather than
left to inference.

`prefix+ctrl+p` rather than `prefix+p`: the latter is the natural fit but is
commonly taken already (`mr04vv/herdr-pane-navigator` binds it). Any key works.

## Using it

Type to filter. `Enter` runs the selected entry; `↑` / `↓` (or `Ctrl-P` /
`Ctrl-N`) move the selection.

Entries that need a target you must choose — `Focus tab...`, `Move pane to tab...`,
`Close workspace...`, `Open worktree...` — open a second list of the live tabs,
panes, workspaces or worktrees when you pick them. Worktrees are those of the
repository behind the workspace you opened the palette from, listed by branch;
`Remove worktree...` lists only the open ones herdr created, and herdr refuses
one with uncommitted or untracked changes. `Esc` there backs out to the command
list rather than closing the palette.

`Arrange panes...` changes the layout of the tab you opened the palette from.
With two panes, choose side by side or stacked. With three, choose an even row
or column layout, or place two panes together on the left, right, top or bottom.
Unzoom the tab first. The palette moves live panes through a temporary tab and
back, keeping their processes, IDs and original tab. If interrupted, check for
an `Arrange panes` tab holding any panes that still need to be moved back.
The workspace's first tab asks for confirmation before moving panes because
Herdr may change the workspace's automatic name and base directory.

`Stop herdr server...` kills every pane and the agents running in them. It asks
first, with `Cancel` selected; move to `Stop herdr server` and press `Enter` to
go ahead.

Entries that need a name you must type — `Rename tab...`, `Rename workspace...`,
`Rename pane...`, `Rename agent...` — open an input instead of a list. They act on what you were
looking at when the palette opened, not on something you pick, and the input
starts from that thing's current name so renaming is an edit rather than a
retype. `Rename agent...` changes the name of the agent running in that pane
(the one `herdr agent rename` sets), and says so from herdr when the pane runs
none; herdr judges the name and its error is shown as is, and `--clear` is
refused as it is for a pane. `New worktree...` asks for a branch
name the same way and starts empty.
`Enter` runs it, `Esc` backs out. A name may contain spaces; it reaches
herdr as one argument.

A name longer than the popup scrolls: the input keeps the text before the cursor
in view, so the cursor and whatever you just typed stay on screen. Wide characters
and emoji are measured as the terminal draws them, and a clip never lands inside a
glyph.

The query and the name are edited with the usual readline keys:

| Key | Does |
|---|---|
| `←` / `→`, `Ctrl-B` / `Ctrl-F` | Move one character |
| `Home` / `End`, `Ctrl-A` / `Ctrl-E` | Move to the start / end |
| `Alt-B` / `Alt-F` | Move one word |
| `Backspace` / `Ctrl-H`, `Delete` / `Ctrl-D` | Delete the character before / after the cursor |
| `Ctrl-W` / `Alt-Backspace`, `Alt-D` | Delete the word before / after the cursor |
| `Ctrl-U` / `Ctrl-K` | Delete everything before / after the cursor |

A word is a run of non-spaces, so `Ctrl-W` takes `pane:right` whole. The `Alt`
keys need your terminal to send `Option` as `Meta` on macOS.

**Dismissal is `Esc`, `Ctrl-C`, or picking an entry.** There is no
click-outside-to-dismiss: no mouse events reach a plugin at all.

Ordering is frecency — entries you run often and recently rise to the top.

## Configuration

Set `$HERDR_PLUGIN_CONFIG_DIR` (Herdr provides it) and drop a `catalog.toml`
there to replace the shipped catalog:

```toml
# The herdr release you last verified these entries on.
checked_against = "0.9.0"

[[command]]
id = "pane.split.right"
title = "Split pane: right"
args = ["pane", "split", "--pane", "{pane}", "--direction", "right"]
contexts = ["pane"]
```

Your file **replaces** the shipped one wholesale rather than merging entry by
entry — a merge would leave you unable to *remove* an entry, which is half of
what correcting a catalog means. Start from
[`herdr/catalog.toml`](herdr/catalog.toml) and edit.

- `args` is appended to herdr's binary and run as written. The palette handles
  two entries of its own: `palette arrange-panes`, and `palette stop-server`,
  which requires `confirm`.
- `{pane}`, `{tab}`, `{workspace}` resolve from the invocation's context — the
  pane you were in when the palette opened, not the palette's own pane. An entry
  naming an id the invocation lacks is not offered rather than failing when
  picked. `{repo}` is the root of the Git repository behind `{workspace}`,
  looked up when the entry is picked.
- `resolve` marks an entry that cannot name its target until open time. Its value
  is the list API whose rows become the second-step candidates (`tab list`,
  `pane list`, `workspace list`, `worktree list`), and the chosen id is
  substituted for `{}`. A worktree row has no id, so the flag before `{}` picks
  the column: `--path` its path, `--workspace` the workspace it is open in.
  The `layout presets` picker instead supplies a preset ID generated by the
  palette for the tab's current pane count.
- `prompt` marks an entry whose argument is typed rather than picked. Its value
  labels the input, and what you type is substituted for `{text}`. A rename
  opens seeded with the current name of what it acts on. The text becomes a
  single argument, so a name with spaces is not split.
- `confirm` marks an entry to ask about before it runs. Its value is the
  warning shown, and the entry runs only after you move off `Cancel`. An entry
  that also has `resolve` or `prompt` is skipped.
- `contexts` limits where the entry is offered.
- `binding` names the `[keys]` action in **your** `config.toml` that does the
  same thing, so the palette can show the key beside the entry (see below).

### Settings

`settings.toml` in the same directory holds settings that are not about the
catalog, so changing one does not mean copying the whole catalog — today the
`[auto_name]` table described below.

The file is optional — without it every default applies. One that cannot be
read or parsed, or that carries a key the palette does not know, is reported in
the footer and the defaults apply. The exception is `icons`, from releases
whose rows had icons: it is ignored with a footer note, and everything else in
the file still applies. A leftover `icon` on a catalog entry is named in the
footer the same way, and the entry is still offered.

### Generating a workspace, tab or pane name

`Rename workspace...`, `Rename tab...` and `Rename pane...` show an
`✨ Auto generate` row under their input. Press `↓` to reach it and `Enter` to
ask a local [Ollama](https://ollama.com) for a name; the answer replaces the
input, and nothing is renamed until you press `Enter` there. `Esc` cancels a
running request. After an answer the row shows how long
it took, and says `unchanged` when the suggested name is the one already in the
input. The model reads the title, working directory and git branch of
each pane in what is being renamed — the workspace, the tab, or the one pane —
plus the last 120 lines of the pane the palette was opened from when it is part
of it (for a pane rename, that pane's own last 120 lines).

The plugin only talks to an Ollama that is already running; it does not install
or start one. The `[auto_name]` table in `settings.toml` points it elsewhere:

```toml
[auto_name]
model = "qwen3.5:4b"                  # the default; pull it with `ollama pull`
base_url = "http://localhost:11434"   # the default; plain http only
timeout_secs = 60                     # the default
```

`base_url` must be `http://`: the binary carries no TLS stack.

Popup size and placement live in the manifest (`herdr-plugin.toml`), not here —
`herdr plugin pane open` has no `--width` / `--height` flags, so the action hop
cannot pass a size. The shipped values are 60 columns by 45% of the rows, sized
against the **keyboard-up** state: on a phone, raising the keyboard is what using
the palette means, and sizing against the idle state loses about a third of the
box exactly when it matters.

## Each entry shows the key that reaches it

An entry you can also reach by a keybinding shows that key, dimmed, to the right
of its title — so using the palette is also how you learn the shortcut that makes
it unnecessary.

```
▸ Split pane: right                                 prefix+v
  Split pane: down                              prefix+minus
  Focus pane: left                                  prefix+h
  Zoom pane: toggle                                 prefix+z
  Swap pane: left
  Rename pane...                              prefix+shift+p
  Move pane to tab...
27/27 ⋅ esc to close                                  v0.2.0
```

The key shown is **your** key. Herdr's shipped defaults come from
`herdr --default-config`, and anything you set in `config.toml` overrides them —
a plain string or a list, of which the first is shown — so a rebound action shows
what you bound it to. An action with no key — one you deliberately cleared
(`new_tab = ""`), or one Herdr ships without a key (`Resize pane: …`) — reads
`unbound`, which is a different thing from the blank shown when nothing claims to
know of a shortcut at all. A resize row reads `unbound` even though resize
mode (`resize_mode`, `prefix+r` by default) resizes too: entering that mode is a
separate action.

Your own plugin actions need no setup: a `[[keys.command]]` block with
`type = "plugin_action"` is matched by its `command`, which is already the id the
palette uses. Built-ins need the `binding` key above, because Herdr's action
names are a separate vocabulary from the argv the catalog runs — `tab rename` is
`rename_tab`.

A blank key means one of two things, both deliberate. Some entries are not the
same command as any bound action — `Close tab...` picks a tab while Herdr's
`close_tab` closes the current one — so claiming its key would be a lie. Others
name an action Herdr binds but does not list in `herdr --default-config`
(`Swap pane: …`); set one yourself and it appears.

## The catalog drifts, and says so when it does

Nothing enumerates Herdr's built-ins, so the catalog is hand-written argv — and
it goes stale when Herdr changes its CLI. Three things make that visible rather
than silent:

- CI runs each CLI entry in a throwaway Herdr session and names the entry and
  argv if Herdr rejects it. `Arrange panes...` is tested through the palette
  with a real Herdr server. Run both checks with
  `just fetch-herdr && just catalog-e2e arrange-e2e`.
- `checked_against` pins the herdr release the entries were last verified on.
  When the running herdr is older, the palette says so in its footer rather than
  refusing — most entries still work. It is deliberately not
  `min_herdr_version`, which is the manifest's hard install gate.
- A failed dispatch surfaces as an error naming the command id, so a drifted
  entry reports itself the first time you use it.

## Development

`herdr plugin link` installs from a local checkout and **skips `[[build]]`
entirely**, so the install script's fetch path is only exercised by a real
`herdr plugin install`. The everyday loop is:

```sh
cargo build --release
mkdir -p bin && cp target/release/herdr-command-palette bin/
herdr plugin link .
```

`just` runs the checks CI runs except the ones needing a fetched herdr and the
`cargo deny` audit; [`docs/ci.md`](docs/ci.md) has what runs and why. Design
rationale — every measurement and every rejected alternative — is in
[`docs/design.md`](docs/design.md).

## License

MIT. See [LICENSE](LICENSE).
