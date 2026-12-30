# ADR 0003 — The stop entry names a palette command, not `server stop`

Status: accepted (2026-12-31).

## Context

`herdr/catalog.toml` comes from the installed checkout, while
`herdr/install.sh` downloads the binary released for the manifest's version.
Between a merge to `main` and the next release, an install can therefore pair a
new catalog with an older binary. An older binary ignores a catalog key it does
not know, so an entry spelled `server stop` with `confirm` would kill every pane
and agent on one `Enter`.

## Decision

The shipped entry's `args` are `palette stop-server`. The palette runs
`server stop` for them, and rejects the entry when it has no `confirm`.

An older binary passes the two words to herdr, which answers
`unknown command: palette` with exit 2 (checked on 0.9.5), so nothing stops.

## Rejected

| Route | Why not |
|---|---|
| Add the entry in a second change, after a release carries `confirm` | Holds only while the two merges are not released together, which nothing enforces |

## Limits

- On an older binary the entry is listed and reports a failure when picked.
- A user's own catalog can still spell `server stop`; the palette then applies
  none of the above to it.
