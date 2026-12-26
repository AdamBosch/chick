# chickctl

Command-line control for chick-wm. Replaces: hyprctl, swaymsg.

**Status:** not started

## Goal
Control and inspect `chick-wm` from scripts.

## Milestones
1. `version`, `outputs`, `workspaces`, `windows`, with `--json`
2. `dispatch <action>` for anything a keybind can do
3. `reload`, and `subscribe` to stream events

## Watch out for
- All message types live in `chick-ipc`. This crate only parses arguments and prints.
- Use clear exit codes: for example, one for "chick-wm is not running".

## Suggested crates
`clap`

## Done when
Every action in the WM config can also be run from the command line.
