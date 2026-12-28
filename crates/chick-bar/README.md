# chick-bar

Status bar. Replaces: waybar.

**Status:** usable (all milestones done)

## Goal
A bar on each output, made of modules.

## Protocols and services
`wlr-layer-shell-unstable-v1`, `ext-workspace-v1`, `chick-ipc`, UPower, BlueZ, iwd, MPRIS, StatusNotifierItem and `com.canonical.dbusmenu` over D-Bus, and the PulseAudio interface of PipeWire

## Modules
| Name | Shows | Mouse |
| --- | --- | --- |
| `workspaces` | those of the output that are not hidden | click switches |
| `clock` | time, calendar as tooltip | click shows the date too |
| `battery` | charge, time left as tooltip | |
| `language` | the keyboard layout, such as `US`, its full name as tooltip. Only with `chick-wm` | |
| `volume`, `microphone` | the default device | click mutes, wheel changes |
| `network` | cable or Wi-Fi, details as tooltip | `on_click` |
| `bluetooth` | on, off or connected, devices as tooltip | `on_click` |
| `media` | what plays | click pauses, right is next, middle is previous |
| `tray` | icons of other programs, their name as tooltip | click activates, or opens the menu if there is nothing else; right opens the menu, middle is the second action, wheel goes to the program |
| `power` | a button | click opens a menu with `chick-launch` |
| `custom/NAME` | fixed text, or the output of a script | `on_click`, `on_right_click` |

A module without its service or device is hidden.

## Milestones
1. ~~Empty bar on each output, module interface, clock~~ (done)
2. ~~Workspaces through `ext-workspace-v1`, with click to switch~~ (done)
3. ~~Battery and `custom` (run a script, read waybar-style JSON)~~ (done)
4. ~~Volume, microphone, network, bluetooth, media player~~ (done)
5. ~~Tray (StatusNotifierItem) and menus~~ (done)
6. ~~Keyboard layout through `chick-ipc`, hidden on other compositors~~ (done). On mango, a `custom` module does it, see `example.toml`.

## Watch out for
- Prefer events over polling. One slow module must never freeze the bar.
- The keyboard layout is only known to the focused client, so that module needs `chick-ipc`.
- One module per file in `src/modules/`.

## Done when
It covers the user's waybar (`~/.config/waybar/config-mango`) and replaces it.

## Using it
It can run next to waybar, to compare them:

```bash
cargo run --release -p chick-bar -- --config crates/chick-bar/example.toml
```

`example.toml` matches the user's waybar. After changing the config or the theme, reload with `pkill -HUP chick-bar`. If a file has a mistake, the old settings stay and the error is logged.

The config is `~/.config/chick/chick-bar.toml`, or the file given with `--config`. These are the defaults:

```toml
position = "top"         # or "bottom"
outputs = []             # such as ["eDP-1"], empty means all
height = 28              # of the boxes, in logical pixels, as all sizes
edge_gap = 5             # to the edge of the screen
side_gap = 8             # to the sides of the screen
window_gap = 2           # to the windows
gap = 6                  # between boxes
padding = 12             # inside the boxes

left = ["workspaces", "language"]
                         # modules in a list of their own share a box: [["clock", "battery"]]
center = ["media"]
right = ["volume", "microphone", "battery", "tray", "clock", "bluetooth", "network", "power"]

[clock]                  # as for strftime
format = "%H:%M"
other_format = "%a, %d %b, %H:%M"

[battery]                # percent
warning = 30
critical = 15

[language.names]         # what to show for a layout, instead of its code
# us = "EN"

[volume]                 # also [microphone]
step = 2                 # percent for each step of the wheel, negative turns it around

[network]                # also [bluetooth]
on_click = ""

[media]
players = []             # such as ["spotify"], best first, empty means any
ignore = []
max_length = 40          # characters

[tray]
icon_size = 16
icon_theme = "Adwaita"
show_passive = false     # also icons that say they have nothing to tell
```

Tables for `custom` modules have these keys, and so does `[power]`:

```toml
[custom.weather]
text = ""                # shown until `exec` prints something
exec = "weather.py"      # run by sh
interval = 1800          # seconds; without it, exec runs once and every line replaces the text
json = true              # reads `text`, `tooltip` and `class`, as for waybar
on_click = ""            # `exec` runs again after it
on_right_click = ""
```

The classes `muted`, `accent`, `warning` and `critical` change the colours. `text` and `tooltip` may have `<b>`, `<i>` and `<u>`. Other Pango markup is shown as it is.

## Decisions
- A module implements `Module` (`src/modules/mod.rs`): what it shows, its tooltip, and what the mouse does. It gets events through its `Slot`, and after each one the bar compares what all modules show and draws only if that changed.
- All D-Bus services share one thread, on which each has a connection of its own, so one that hangs or floods the bar does not hold up the others (`bus.rs`). Nothing on that thread may block for long. Any signal of the service makes it read the whole state again, which is simpler than following each change. Only UPower may be started by asking for it. For the others the bar first asks the bus if they are running, because the calls of `zbus` that can say so in a flag bring in 100 kB of code.
- `language` connects to `chick-wm` on a thread, because that may block. Then the socket is in the event loop, so a reload closes it and no thread is left. If `chick-wm` ends the connection, the module hides until the bar is reloaded.
- `language` shows the code of the layout, because `chick-wm` knows no language. Codes are mostly countries, so `us` gives `US`, and `[language.names]` can change that.
- `libpulse-binding` is used for the volume. The `pipewire` crate would need far more code to find and set volumes, and clang to build.
- iwd tells when the signal strength passes one of four limits, so nothing is polled. Only one program can ask for that at a time. With other Wi-Fi services, such as NetworkManager, there is no network name or strength.
- Scripts run in process groups of their own, which end with the bar. One that fails runs again within 30 seconds, for example when there is no network yet after login.
- Only one program per session keeps the list of tray icons (`watcher.rs`). The bar waits in line for that name and never takes it away: next to waybar it shows waybar's list, and it goes on with the same icons when waybar ends.
- Every tray icon has a connection of its own, as the other services do, so a program that hangs only affects its own icon.
- Tray programs that do not say whether they are only a menu (`ItemIsMenu`) are treated as such, because `libappindicator` leaves it out.
- Menus are layer surfaces, because `chick-ui` has no popups. Invisible surfaces on every output catch the clicks next to them, and the menu has the keyboard while it is open. A submenu replaces the menu, with a row to go back. A module only says which menu to show (`Module::menu`), so others can have one too.
- Not supported in the tray: icons inside menus, icons that are animations, activation tokens (a program may be unable to raise its window), and old XEmbed icons.
- A reload starts everything over in the same process, so the bar is gone for a moment.
- Tooltips are layer surfaces of their own that let clicks through, because `chick-ui` has no popups.
- If a screen is too narrow, the centre is hidden first, then boxes on the left.
- The text of `custom` modules, tooltips included, uses `chick_ui::markup`, shared with `chick-notify`.
- "Log out" runs `chickctl dispatch quit`. On other compositors it falls back to `loginctl terminate-session`, but after that SDDM 0.21 shows no login screen: its helper is killed with exit code 1, which it takes for a failed login. There, set `on_click` in `[power]` to a menu that quits the compositor.

## Testing
`tests/bar.rs` runs the program against a fake compositor on a D-Bus of its own. It needs `dbus-daemon`. It covers outputs that come and go, drawing only on changes, workspaces, scripts, clicks, tooltips, reloading, services that start and stop (a player and a battery), the keyboard layout from a fake `chick-wm`, tray icons with their clicks and menus, sharing the tray with another bar and taking over from it, and missing protocols.

On 2026-12-26, seen in a headless mango with a virtual pointer: scales 1 and 1.5, both positions, hotplug, tooltips, the user's weather script, and with a PipeWire of its own the wheel, muting, and the sound server going away and coming back. Five reloads left no threads or files open. While idle it did not wake up once in 10 seconds, and used about 18 MB of memory.

The tray was seen on the same day in a headless mango at scale 1, on a D-Bus of its own, with two `libayatana-appindicator` programs, a virtual pointer and a virtual keyboard: icons, tooltip, menus, a check mark that changes, a submenu with 60 entries, scrolling, arrow keys, Escape, and clicks next to the menu. A second waybar on that bus could join, take over and hand back the list, and all icons stayed. Idle with two icons, it did not wake up in 10 seconds and used about 17 MB. Five reloads left no threads or files open.

On 2026-12-27, `language` was seen with the real `chick-wm`, nested in a window on Xvfb with `us,se`: it followed `chickctl dispatch keyboard-layout next`, was right again after three reloads, which left no threads or files open, and did not wake up in 3 seconds. Not tried: switching with a real keyboard.

On 2026-12-28, in a headless sway with all default modules and one script, a release build had 5 threads (9 before the services shared one) and used about 17 MB. An update of one text took about 0.4 ms of CPU time. Five reloads left no threads or files open.

On 2026-12-26, for a few seconds next to waybar on the live session with two monitors: it showed the same workspaces, layout, weather, track, volume, battery, time and Wi-Fi.

A second PipeWire with WirePlumber is not isolated: it sets the volumes of the real sound card. Test with a null sink and without WirePlumber.

Not tried with the tray: the live session, programs made with Electron or Qt, other scales, a bar at the bottom, and several monitors.

Not tried: clicks on the live session, the power menu, running on battery, connecting Bluetooth devices, a change in Wi-Fi strength, a cable, suspend, and a compositor other than mango.
