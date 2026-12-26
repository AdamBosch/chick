# chick-ipc

Message types and client for talking to chick-wm.

**Status:** usable (all milestones done). Only tested against a fake server, because `chick-wm` does not exist yet.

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
1. ~~Version handshake, request and response types, and errors~~ (done)
2. ~~Client, tested against a fake server on a socket pair~~ (done)
3. ~~Event subscription~~ (done)

## Done when
`chickctl` and `chick-wm` can both be written using only this crate for IPC.

## The protocol
Everything is one JSON value per line.

1. The server speaks first: `{"protocol":1,"version":"0.1.0"}`. The client leaves if it does not know that protocol version.
2. The client sends requests: `"outputs"`, `"workspaces"`, `"windows"`, `{"dispatch":"focus left"}` or `{"subscribe":["mode","workspaces"]}`.
3. Each gets one reply, in order: `{"ok":"done"}`, `{"ok":{"windows":[...]}}` or `{"error":"..."}`. An error, also for a line the server cannot read, keeps the connection open.
4. After the reply to `subscribe`, the server only sends events, such as `{"mode":"resize"}`. It first sends one of each subscribed kind with the current state, except for `config_reload`.

The tests in `src/message.rs` show the exact JSON of every type.

## Using it
- **Client:** see the example at the top of `src/lib.rs`. Requests block for at most about 5 seconds at a time.
- **Not chick-wm:** `ClientError::NotRunning` also means that another compositor is running. The bar should then hide what needs this crate.
- **Event loop:** `Events` gives its file descriptor. When it is readable, call `poll` until it gives `None`. Also do that once directly after subscribing.
- **Server:** `crates/chick-wm/src/ipc.rs` is the real one, `tests/client.rs` has a small one. A server needs `socket_path`, `Lines` with `MAX_REQUEST`, `decode` and `encode`. It must itself create the directory with mode 0700, replace a stale socket, keep its streams non-blocking, and buffer or drop clients that do not read.
- **JSON output:** `encode` works on every type, so `chickctl --json` needs no other crate.

## Changing the protocol
- Raise `PROTOCOL` only when older programs would break: something removed, renamed or with another meaning.
- New requests, actions, event kinds and fields do not need that. Make new fields an `Option` or give them `#[serde(default)]`. Never add `deny_unknown_fields` here.
- Clients only get the event kinds they name, so a new kind never reaches a program that does not know it.

## Decisions
- `Action` has one text form, such as `resize 10 -5`, for the messages, the command line and the keybinds in the config of `chick-wm`. `Action::HELP` lists them for `chickctl`. Names (outputs, layouts, modes, scratchpads) are single words, so `chick-wm` should refuse others in its config.
- The set of actions comes from the milestones of `chick-wm` and the user's mango keybinds. Overview, global windows and other extras of mango can be added when `chick-wm` gets them.
- Layout names are plain text, because `chick-wm` decides which exist. It answers with an error for an unknown one.
- Reloading is an action, not a request of its own. Its reply has the config error.
- `outputs`, `workspaces` and `windows` overlap with standard protocols, but `chickctl` needs them in a form for scripts. The bar should still use `ext-workspace-v1`. The `workspaces` event exists because that protocol does not tell the layout.
- Window rules belong in the config of `chick-wm`. Here, `windows` only shows what they can match on.
