# chick-bar

Status bar. Replaces: waybar.

**Status:** not started

## Goal
A bar on each output, made of modules.

## Protocols and services
`wlr-layer-shell-unstable-v1`, `ext-workspace-v1`, D-Bus services per module

## Modules the user has today
| Position | Modules |
| --- | --- |
| Left | bluetooth, network, weather (custom script), keyboard layout |
| Centre | workspaces |
| Right | media player, microphone, volume, battery, tray, clock, power menu |

Existing config to match: `~/.config/waybar/` (`config-mango` is the active one).

## Milestones
1. Empty bar on each output, module interface, clock
2. Workspaces through `ext-workspace-v1`, with click to switch
3. Battery and `custom` (run a script, read waybar-style JSON)
4. Volume, microphone, network, bluetooth, media player
5. Tray (StatusNotifierItem) and menus. This is large, so give it its own chat.

## Watch out for
- Prefer events over polling. One slow module must never freeze the bar.
- The keyboard layout is only known to the focused client, so that module needs `chick-ipc`. Hide it on other compositors.
- One module per file in `src/modules/`.

## Done when
It covers the table above and replaces waybar.
