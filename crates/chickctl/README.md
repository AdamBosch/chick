# chickctl

Command-line control for chick-wm. Replaces: hyprctl, swaymsg.

**Status:** usable (all milestones done). Every action was run on 2026-12-26 against a `chick-wm` in a window, with one output.

## Goal
Control and inspect `chick-wm` from scripts.

## Milestones
1. ~~`version`, `outputs`, `workspaces`, `windows`, with `--json`~~ (done)
2. ~~`dispatch <action>` for anything a keybind can do~~ (done)
3. ~~`reload`, and `subscribe` to stream events~~ (done)

## Watch out for
- All message types live in `chick-ipc`. This crate only parses arguments and prints.
- Use clear exit codes: for example, one for "chick-wm is not running".

## Using it
```bash
chickctl windows
chickctl dispatch move-to-workspace 3
chickctl dispatch spawn "notify-send 'two words'"
chickctl subscribe --json mode workspaces
```

`chickctl --help` lists all actions. It talks to the `chick-wm` of `WAYLAND_DISPLAY`, so from outside a nested one: `WAYLAND_DISPLAY=wayland-2 chickctl windows`.

| Exit code | Meaning |
| --- | --- |
| 0 | It worked |
| 1 | `chick-wm` refused, such as for an unknown layout or while the screen is locked, or something else went wrong |
| 2 | The command line is wrong, also for an unknown action. Nothing was sent |
| 3 | `chick-wm` is not running, or it ended meanwhile |

## Decisions
- No `clap`: the arguments are few, and the other programs parse theirs by hand too.
- Scripts should use `--json`, which is exactly the JSON of `chick-ipc`, one line for each answer or event. The text is for people and may change.
- Everything after `dispatch` is the action, joined with spaces as `ssh` does. So `resize -10 0` needs no `--`, and a command for `spawn` needs its own quotes for the shell.
- `subscribe` ends with code 3 when `chick-wm` quits. It does not connect again, so that scripts can decide.
- `dispatch` only waits until `chick-wm` did the action, not for programs: a window that was told to close can still be there.
- Text from windows is printed without control characters, because a title could otherwise control the terminal.

## Done when
Every action in the WM config can also be run from the command line.
