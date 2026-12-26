# chick-ipc

Message types and client for talking to chick-wm.

**Status:** not started

## Goal
The contract between `chick-wm` and the programs that control or observe it.

## Scope
- Request, response and event types (serde)
- Framing: one JSON object per line over a Unix socket at `$XDG_RUNTIME_DIR/chick/$WAYLAND_DISPLAY.sock`
- A blocking client, plus access to the raw file descriptor for event loops

Only add what standard Wayland protocols cannot do: keybind mode, keyboard layout name, config reload, layout changes, window rules. Workspaces for the bar go through `ext-workspace-v1`, so the bar also works on other compositors.

## Suggested crates
`serde`, `serde_json`

## Milestones
1. Version handshake, request and response types, and errors
2. Client, tested against a fake server on a socket pair
3. Event subscription

## Done when
`chickctl` and `chick-wm` can both be written using only this crate for IPC.
