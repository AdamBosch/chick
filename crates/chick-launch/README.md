# chick-launch

Application launcher and menu. Replaces: fuzzel, wofi, rofi.

**Status:** not started

## Goal
Fuzzy-find and start applications, and act as a general picker for scripts.

## Protocols
`wlr-layer-shell-unstable-v1` with exclusive keyboard focus, `xdg-activation-v1`

## Milestones
1. `--dmenu` mode: lines in on stdin, choice out on stdout
2. Application mode: read `.desktop` files, start the choice detached
3. Fuzzy matching ranked by how often entries are used
4. Icons

## Watch out for
- It must feel instant. Show the window first, then load icons.
- Follow the desktop entry spec for `Exec` field codes, `NoDisplay`, `OnlyShowIn` and `Terminal`. Do not pass `Exec` to a shell.
- Running it a second time should close it (currently done with `pkill fuzzel || fuzzel`).

## Done when
It replaces fuzzel on the user's `SUPER+D` binding.
