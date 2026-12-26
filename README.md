# chick

A self-made Wayland desktop in Rust: a window manager and the programs around it, replacing the Hyprland and sway tools.

Work in progress: the table below shows what is built. Each package has a README with its goal, protocols, milestones and pitfalls.

## Packages, in suggested build order

| # | Package | What it is | Replaces | Status |
| --- | --- | --- | --- | --- |
| 1 | [chick-common](crates/chick-common/README.md) | Shared config loading, theme, paths and logging | shared library | usable |
| 2 | [chick-ui](crates/chick-ui/README.md) | Wayland client toolkit: surfaces, input and drawing | shared library | usable |
| 3 | [chick-paper](crates/chick-paper/README.md) | Wallpaper daemon | hyprpaper, swaybg | usable |
| 4 | [chick-sunset](crates/chick-sunset/README.md) | Night light daemon | hyprsunset, gammastep | usable |
| 5 | [chick-idle](crates/chick-idle/README.md) | Idle daemon | hypridle, swayidle | usable |
| 6 | [chick-lock](crates/chick-lock/README.md) | Screen locker | hyprlock, swaylock | usable, not yet tried on a real session |
| 7 | [chick-notify](crates/chick-notify/README.md) | Notification daemon | mako, dunst | usable |
| 8 | [chick-launch](crates/chick-launch/README.md) | Application launcher and menu | fuzzel, wofi, rofi | usable |
| 9 | [chick-bar](crates/chick-bar/README.md) | Status bar | waybar | usable |
| 10 | [chick-clip](crates/chick-clip/README.md) | Clipboard tools and history | wl-clipboard, cliphist | usable |
| 11 | [chick-shot](crates/chick-shot/README.md) | Screenshots and region selection | grim, slurp | usable, not yet tried on a real session |
| 12 | [chick-ipc](crates/chick-ipc/README.md) | Message types and client for talking to chick-wm | shared library | usable, `chick-wm` does not serve it yet |
| 13 | [chick-wm](crates/chick-wm/README.md) | Wayland compositor and window manager | Hyprland, sway, mango | runs in a window with tiling, scrolling, floating, fullscreen, workspaces, layer shell, ext-workspace and several monitors, and on real hardware from a TTY (milestones 1 to 5, part of 6) |
| 14 | [chickctl](crates/chickctl/README.md) | Command-line control for chick-wm | hyprctl, swaymsg | not started |
| 15 | [chick-portal](crates/chick-portal/README.md) | Desktop portal backend | xdg-desktop-portal-hyprland, xdg-desktop-portal-wlr | not started |

The order is not strict. What matters:

- `chick-common`, then `chick-ui` come first, because most programs use them.
- The programs use standard Wayland protocols, so they can be built and used on mango now, long before `chick-wm` exists.
- `chick-wm` does not need `chick-ui`. After `chick-common` and `chick-ipc`, it can go on alongside everything else.

## Working on a package

Start a new chat in this folder, one package (or one milestone, for large ones) at a time:

> Build chick-paper, milestones 1 and 2. Follow CLAUDE.md and crates/chick-paper/README.md.

Claude Code reads `CLAUDE.md` by itself. It holds the rules all chats share.

Chats running at the same time should each use their own git worktree and package. Avoid having two of them change `chick-common`, `chick-ui` or `chick-ipc` at once.

## Commands

```bash
cargo run -p chick-paper
```

```bash
cargo test -p chick-paper
```

## Later ideas

No package exists for these yet: polkit agent, volume and brightness popup, brightness control (replacing `brightnessctl`), login greeter (replacing SDDM), power menu, colour picker.
