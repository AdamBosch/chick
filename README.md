# chick

A self-made Wayland desktop in Rust: a window manager and the programs around it, replacing the Hyprland and sway tools.

![Two tiled terminals with the bar at the top, a notification, and the launcher open in the middle](docs/screenshot.png)

- **A whole desktop:** window manager, bar, launcher, notifications, wallpaper, lock screen, screenshots, clipboard history, night light and login screen.
- **Use all of it or only parts:** each program runs on its own. All except `chickctl` also work on other Wayland compositors that have the protocols they need.
- **Works without a config file:** settings are optional, and one theme file sets the colours and fonts of everything.
- **Quiet:** programs wait for events instead of polling, so they use no CPU while idle.

> [!NOTE]
> This is a young project, made for one person's laptop. Most programs were only tried on that machine and on [mango](https://github.com/mangowm/mango). The Status column under [Packages](#packages) says what is known to work, and each package README lists what was not tried.

**Contents:** [Try it in a window](#try-it-in-a-window) · [Install it](#install-it) · [First keys](#first-keys) · [Configure it](#configure-it) · [Use single programs](#use-single-programs) · [Packages](#packages) · [Problems](#problems) · [Development](#development)

## Try it in a window

This runs the desktop in a window on the one you have now. It installs nothing outside this folder, apart from the build tools.

**1. Install what it needs.** You need Linux with glibc 2.36 or newer, a current stable [Rust](https://rustup.rs), and these libraries:

Arch:

```bash
sudo pacman -S --needed base-devel clang git libinput libpulse libxkbcommon mesa pam pipewire seatd systemd-libs wayland
```

Ubuntu or Debian:

```bash
sudo apt install build-essential git libclang-dev clang libgbm-dev libinput-dev libpam0g-dev libpipewire-0.3-dev libpulse-dev libseat-dev libudev-dev libwayland-dev libxkbcommon-dev pkg-config
```

Also install these to use it:
- `kitty`, the terminal that the built-in key opens. You can choose another one in the config.
- [JetBrainsMono Nerd Font](https://www.nerdfonts.com/font-downloads), the default font. Without a Nerd Font, icons in the bar can be missing.
- Xwayland, only for X11 programs.

**2. Download and build it.** The first build takes a few minutes:

```bash
git clone https://github.com/AdamBosch/chick.git
cd chick
cargo build --release --workspace
```

**3. Start it** with a wallpaper, a bar and a terminal:

```bash
PATH="$PWD/target/release:$PATH" chick-wm sh -c 'chick-paper & chick-bar & exec kitty'
```

In a window, `mod` is `Alt`. Press `Alt+d` for the launcher, `Alt+Return` for another terminal, and `Ctrl+Alt+Shift+q` to quit. The wallpaper is a plain colour until you [choose a picture](#configure-it).

## Install it

Build it first, as above. Then this puts the programs in `/usr/local` and adds "chick" to the sessions of your login screen:

```bash
sudo ./install.sh
```

Run it again after building a newer version. It needs systemd.

**Set up the screen locker.** `install.sh` does not do this, and `chick-lock` refuses to lock without it:

```bash
sudo install -m 644 crates/chick-lock/pam.d/chick-lock /etc/pam.d/chick-lock
```

The PAM files in this repository are written for Arch. On another distribution, check them first.

**Choose what starts with the desktop.** Only the window manager starts by itself. Put the rest in `~/.config/chick/chick-wm.toml`:

```toml
autostart = ["chick-paper", "chick-bar", "chick-notify", "chick-idle"]
```

You can add `"chick-sunset"` for the night light and `"chick-clip watch"` for clipboard history.

Now log out, and choose "chick" on the login screen.

**The login screen is separate.** `install.sh` also installs `chick-greet`, but does not turn it on. A mistake there can leave you without a graphical login, so follow [its own steps](crates/chick-greet/README.md#trying-it-and-the-way-back).

**To remove everything** that `install.sh` installed:

```bash
sudo ./install.sh --remove
```

## First keys

`mod` is the `Super` (Windows) key, or `Alt` when running in a window.

| Keys | What they do |
| --- | --- |
| `mod+Return` | Open a terminal |
| `mod+d` | Open the launcher |
| `mod+q` | Close the window |
| `mod+h/j/k/l` | Go to the window on the left, below, above or on the right |
| `mod+shift+h/j/k/l` | Move the window |
| `mod+1` to `9` | Go to a workspace |
| Swipe left or right with three fingers | Go to the next or previous workspace with windows |
| `mod+shift+1` to `9` | Move the window to a workspace |
| `alt+Tab` | See all windows, and choose one by its letter or with the mouse |
| `mod+f`, `mod+shift+f` | Maximize, fullscreen |
| `mod+v` | Let the window float, or tile it again |
| `mod+n` | Next layout |
| `mod+left mouse`, `mod+right mouse` | Move or resize a window |
| `mod+m` | Quit the desktop |
| `ctrl+alt+shift+q` | Quit, even if the config is broken |

The [chick-wm README](crates/chick-wm/README.md#using-it) has the full list.

## Configure it

All settings are TOML files in `~/.config/chick/`, one for each program that has settings, such as `chick-bar.toml`. Every file and every key is optional. The README of each package lists its settings and defaults.

**Colours and fonts** for all programs, in `theme.toml` ([all keys](crates/chick-common/README.md#theme-file)):

```toml
[colors]
background = "#1e2027"
accent = "#90b1b1"

[font]
family = "JetBrainsMono Nerd Font"
size = 14
```

**Wallpaper**, in `chick-paper.toml`:

```toml
image = "~/Pictures/wallpaper.jpg"
```

**Keyboard and key bindings**, in `chick-wm.toml` ([all keys](crates/chick-wm/example.toml)):

```toml
[input]
keyboard_layout = "us"

[binds]
"mod+Return" = "spawn foot"
"mod+shift+x" = "spawn loginctl lock-session" # needs chick-idle
"Print" = "spawn chick-shot --select --copy"
```

To use a change, press `mod+shift+r` for `chick-wm`. For `chick-bar`, `chick-idle`, `chick-notify`, `chick-paper` and `chick-sunset`, use `pkill -HUP` and the name, such as `pkill -HUP chick-bar`. Restart `chick-clip watch`. The others read their settings each time they start.

## Use single programs

You can keep your compositor and replace one tool at a time. For example, build and install only the launcher:

```bash
cargo install --path crates/chick-launch
```

Stop the program it replaces first: only one can show notifications, control the night light or draw the wallpaper. The package README says what else to know.

## Packages

| # | Package | What it is | Replaces | Status |
| --- | --- | --- | --- | --- |
| 1 | [chick-common](crates/chick-common/README.md) | Shared config loading, theme, paths and logging | shared library | usable |
| 2 | [chick-ui](crates/chick-ui/README.md) | Wayland client toolkit: surfaces, input and drawing | shared library | usable |
| 3 | [chick-paper](crates/chick-paper/README.md) | Wallpaper daemon | hyprpaper, swaybg | usable |
| 4 | [chick-sunset](crates/chick-sunset/README.md) | Night light daemon | hyprsunset, gammastep | usable |
| 5 | [chick-idle](crates/chick-idle/README.md) | Idle daemon | hypridle, swayidle | usable |
| 6 | [chick-lock](crates/chick-lock/README.md) | Screen locker | hyprlock, swaylock | usable, suspend not yet tried |
| 7 | [chick-notify](crates/chick-notify/README.md) | Notification daemon | mako, dunst | usable |
| 8 | [chick-launch](crates/chick-launch/README.md) | Application launcher and menu | fuzzel, wofi, rofi | usable |
| 9 | [chick-bar](crates/chick-bar/README.md) | Status bar | waybar | usable |
| 10 | [chick-clip](crates/chick-clip/README.md) | Clipboard tools and history | wl-clipboard, cliphist | usable |
| 11 | [chick-shot](crates/chick-shot/README.md) | Screenshots and region selection | grim, slurp | usable |
| 12 | [chick-ipc](crates/chick-ipc/README.md) | Message types and client for talking to chick-wm | shared library | usable |
| 13 | [chick-wm](crates/chick-wm/README.md) | Wayland compositor and window manager | Hyprland, sway, mango | all milestones done, not yet used for a full day |
| 14 | [chickctl](crates/chickctl/README.md) | Command-line control for chick-wm | hyprctl, swaymsg | usable |
| 15 | [chick-portal](crates/chick-portal/README.md) | Desktop portal backend | xdg-desktop-portal-hyprland, xdg-desktop-portal-wlr | all milestones done, not yet installed or used in a real session |
| 16 | [chick-greet](crates/chick-greet/README.md) | Login screen | SDDM | usable, mango and KWallet not yet confirmed |

`chickctl` controls `chick-wm` from scripts. `chickctl --help` lists everything it can do.

## Problems

- **A program does not start or does less than expected:** run it from a terminal and read what it says. `CHICK_LOG=debug` in front of the command shows more.
- **A setting does nothing:** mistakes in config files are logged with the file, line and key.
- **The bar shows boxes instead of icons:** install a Nerd Font, and name it in `theme.toml`.
- **Part of the bar is missing:** modules without their service or device are hidden, such as the battery on a desktop computer.
- **The screen does not lock:** check that `/etc/pam.d/chick-lock` exists and that `chick-idle` is running.
- **The desktop hangs:** `ctrl+alt+shift+q` quits it, except while the screen is locked. `ctrl+alt+F3` switches to a text login.

## Development

Each package has a README with its goal, protocols, milestones and pitfalls. [CLAUDE.md](CLAUDE.md) holds the rules for the whole project.

```bash
cargo run -p chick-paper
```

```bash
cargo test -p chick-paper
```

The numbers in the table are the suggested build order. It is not strict. What matters:

- `chick-common`, then `chick-ui` come first, because most programs use them.
- `chick-wm` does not need `chick-ui`, only `chick-common` and `chick-ipc`.

### Working on a package with Claude Code

Start a new chat in this folder, one package (or one milestone, for large ones) at a time:

> Build chick-paper, milestones 1 and 2. Follow CLAUDE.md and crates/chick-paper/README.md.

Claude Code reads `CLAUDE.md` by itself.

Chats running at the same time should each use their own git worktree and package. Avoid having two of them change `chick-common`, `chick-ui` or `chick-ipc` at once.

## Later ideas

No package exists for these yet: polkit agent, volume and brightness popup, brightness control (replacing `brightnessctl`), power menu, colour picker.
