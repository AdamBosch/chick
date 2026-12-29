# chick-wm

Wayland compositor and window manager. Replaces: Hyprland, sway, mango.

**Status:** all milestones are done, but nobody has used it for a full day yet. The user ran milestone 5 from a spare TTY on 2026-12-26 and reported that it works, without saying which points under "On real hardware" were tried. Everything after that was only tested in a window, and gamma control not at all. On the same day the user logged in through SDDM, and found that the pointer only moved when something else changed. That is fixed, but not yet confirmed on hardware. The user tried the swipe with three fingers on 2026-12-28, and it works. On the same day, frames, pointer motion and dragging were made cheaper. That was compared with the version before in a headless window, with one and two outputs, but not tried on hardware. The overview (`alt+Tab`) was added on 2026-12-28 as well, and only tested in a headless window, with one and two outputs. Restoring minimized windows (`mod+i`) was added on 2026-12-29, and only tested in a window with one output.

## Goal
The compositor. It is the largest package by far, so plan on many chats: one milestone each. It does not depend on the other programs and they do not depend on it.

## Built on
`smithay`. Study its `anvil` example and the `niri` and `cosmic-comp` projects for structure. Smithay's API changes between versions, so check the docs for the version in use.

## Structure
- `layout/`: pure logic (tiling, floating, fullscreen, focus, workspaces) with no Smithay types, so it can be unit tested
- `backend/`: `winit` (nested, for development), `tty` (real hardware: DRM, libinput and the session) and `devices` (settings of mice and touchpads)
- `screen.rs`: outputs, what is on them, and adding and removing them. `cursor.rs`: cursor themes, for `tty`
- `protocols/`: the handlers Smithay calls, `input/`: keyboard, pointer and bindings. `input/drag.rs` moves and resizes windows with the mouse
- `render.rs`: what is drawn, from front to back. `shapes.rs` and `shaders/`: rounded corners. `motion.rs`: animations. `overview.rs`: all windows at once, with `label.rs` for its letters and `layout/overview.rs` for the places. `blur.rs`: the blurred wallpaper
- `session.rs`: logging in and out. The files for it are in `session/`
- `state.rs`: everything together. `State::run` does an action, and `State::arrange` puts windows in place after any change
- `xwayland.rs`: X11 programs. `ipc.rs`: the server for `chickctl`. `reload.rs`, `rules.rs`, `scratchpad.rs`: what they say

## Milestones
1. ~~Nested window that shows a terminal and takes keyboard and mouse input~~ (done)
2. ~~Tiling layout, focus, workspaces, keybinds from config~~ (done)
3. ~~Floating, fullscreen, mouse move and resize~~ (done)
4. ~~Layer shell, so the bar, wallpaper and launcher work~~ (done)
5. ~~Real hardware: DRM, libinput, session handling, multiple monitors and hotplug~~ (done)
6. ~~Session lock, idle notify, gamma control, data control, image capture, ext-workspace: everything the other packages use~~ (done)
7. ~~IPC server through `chick-ipc`, and live config reload~~ (done)
8. ~~XWayland~~ (done)
9. ~~Looks: rounded corners, blur, animations~~ (done)
10. ~~Session entry for the login manager~~ (done)

## Using it
```bash
cargo run -p chick-wm -- kitty
```

[example.toml](example.toml) has every setting with its default. Colours, and the width and radius of borders, come from `theme.toml`.

Layouts, which `mod+n` goes through:
- `tile`: a master on the left, the others on top of each other on the right
- `vertical-tile`: a master at the top, the others next to each other below
- `scroller`: a row of windows that can be wider than the screen. It scrolls as little as possible, and a bit of the next window stays visible

Built-in bindings. `mod` is `super`, or `alt` in a window, because the compositor around it takes the ones with `super`:

| Keys | Action |
| --- | --- |
| `mod+Return`, `mod+d` | `spawn kitty`, `spawn chick-launch` |
| `mod+q`, `mod+m` | `close`, `quit` |
| `mod+h/j/k/l` | `focus left/down/up/right` |
| `mod+shift+h/j/k/l`, or the arrows | `move left/down/up/right` |
| `mod+shift+Tab` | `focus next` |
| `mod+arrows` | `resize` |
| `mod+shift+r` | `reload` |
| `mod+shift+i`, `mod+i` | `move-to-scratchpad`, which minimizes a window, and `restore-from-scratchpad` |
| `alt+z`, also if `mod` is something else | `toggle-scratchpad`, which shows a minimized window |
| `mod+z`, `mod+shift+z` | `toggle-scratchpad`, `move-to-scratchpad` |
| `mod+v` | `toggle-floating` |
| `mod+f`, `mod+shift+f` | `toggle-maximized`, `toggle-fullscreen` |
| `mod+n` | `layout next` |
| `mod+1` to `9`, `mod+shift+1` to `9` | `workspace`, `move-to-workspace` |
| `mod+comma/period`, `mod+shift+comma/period` | `focus-output previous/next`, `move-to-output previous/next` |
| `mod+Tab`, `mod+ctrl+Left/Right` | `workspace last`, `workspace previous/next` |
| `alt+Tab`, also if `mod` is something else | `toggle-overview` |
| `ctrl+alt+shift+q` | Always quits, and cannot be changed |
| `ctrl+alt+F1` to `F12` | Another virtual terminal, when not in a window |
| `ctrl+alt+shift+o` | Only in a window: splits it into two outputs, or removes the second one |

With the mouse, which cannot be changed yet apart from `mod`:
- `mod+left` moves a window. A tile swaps with the one it is dropped on.
- Both work across outputs. The focus follows the pointer to another output, and actions that change the output bring the pointer along.
- `mod+right` resizes from the closest corner. Between tiles, the closest borders move.
- Title bars and edges that programs draw themselves work too.

On a touchpad, a swipe with three fingers to the left goes to the next workspace that has windows, and to the right to the previous one. Empty ones are skipped, unlike with `workspace next` and `previous`. `swipe_distance` in `[input.touchpad]` says how far the fingers have to go, and 0 turns it off.

`alt+Tab` shows all windows of the output at once, from all its workspaces, like `togglejump` in mango. It stays open after letting go of `alt`:
- The letter on a window goes to it, and so does a click.
- Moving the pointer to a window selects it, and so does `focus next` or `previous`. `alt+Tab` again, or Escape, goes to the selected one. Without a selected one, you stay where you were.
- A right click, or `close`, closes a window. The overview ends when none is left.
- Key bindings come before letters: with `alt+f` in the config, let go of `alt` before pressing `f`. In a window, where `mod` is `alt`, that is so for many letters.
- Actions about workspaces and places, such as `workspace`, `move` or `toggle-fullscreen`, and the swipe do nothing until it is closed.

`[overview]` has its gaps, and `overview` under `[animations]` its speed.

`move-to-workspace` leaves you where you are. With `follow_window = true` under `[workspaces]`, you go to the other workspace together with the window.

Dialogs and windows with a fixed size float by themselves. `[[rules]]` in the config change how certain windows open.

Scratchpads hold windows that are hidden until they are needed. The one without a name takes any window with `move-to-scratchpad`, and shows them one at a time. Those with a name belong to a program, which `toggle-scratchpad NAME` also starts.

A minimized window is one in the scratchpad without a name, as in mango. `toggle-scratchpad` shows it floating, and hides it again. `restore-from-scratchpad` puts it back for good, on the current workspace: the one that is shown there, or else the one that was minimized last. It tiles, floats or fills the screen as it did before. A tile goes where a new window would. Windows in scratchpads with a name are never restored.

X11 programs work if Xwayland is installed. It starts together with the compositor, unless the config has `xwayland = false`. If it crashes, the X11 programs are gone, and `reload` starts it again.

Not there yet:
- X11 programs are blurry on an output with a scale above 1.
- Touchpad gestures other than the swipe with three fingers, touchscreens and tablets do nothing. Outputs cannot be rotated.
- While the screen is locked, only `[locked_binds]` work, which can only run commands.
- Pictures for other programs go through shared memory, not DMA-BUF. Pictures of windows leave out the pointer and menus, and a window on a hidden workspace does not draw anything new.
- Outputs cannot be turned off (`wlr-output-power-management`), so `chick-idle` cannot either.
- Only one GPU is used. Monitors on a second one stay dark.
- The icon under the pointer during drag and drop is not drawn.
- The overview has letters for 26 windows, always the same ones and in this order: `HJKLASDFGQWERTYUIOPZXCVBNM`. The others need the mouse.

## Decisions
- `--kiosk COMMAND` is for `chick-greet`. Nobody has logged in there, so it has no key bindings, not even from the config, because one that starts a program would be a way in. Only switching terminals and `ctrl+alt+shift+q` work. It ends when the command ends, and uses the defaults in place of a config file with a mistake.
- Bindings are `chick_ipc::Action`s in their text form, so the config, `chickctl` and the coming IPC server share one list.
- Smithay comes from crates.io (0.7.1), not from git. Its default features are off, see the root `Cargo.toml`.
- No `Space` from Smithay. The layout already knows where windows are, so `Screen::placed` is enough.
- `Display` stays in `main`, which handles client messages after each wake-up. The usual way, inside the event source, needs `unsafe`.
- What is known about a window (`Placed::opaque` and `seen`) and the blurred wallpaper is only worked out again after something set `stale` or `backdrop_stale`. `State::forget_looks` does that for each commit, and `State::arrange` for the wallpaper. New code that changes a wallpaper, or what a window shows, in another way has to do it too.
- A commit only draws the outputs that show the surface. So do not count on another program to draw soon: whoever changes the picture calls `queue_redraw`.
- A dragged window follows the pointer once before each picture (`refresh_pointer`), not at each motion, because a mouse can report 1000 of them in a second.
- `opt-level = 3` for Smithay and this package was tried on 2026-12-28. It made the program 1.7 MB larger, and frames and motions not measurably faster.
- It only draws when something changed. If a client asks for a frame but changed nothing, a timer answers it, or the two would keep each other busy.
- Hidden and off-screen windows get no frame callbacks and the `suspended` state, so they can stop drawing.
- A window that is partly off-screen is not focused by hovering, only by a click. Focusing it scrolls, which would bring the next one under the pointer, and so on.
- Bindings use the key without modifiers, and fall back to a Latin layout, so they work with `us,se` in both.

- A fullscreen or maximized window hides all others, which then stop drawing. Focusing or opening a tiled window ends it, because that one would be invisible. Floating windows that open or get the focus later show on top, so dialogs work.
- Programs can ask for fullscreen, but not to be maximized: many do that at every start, which makes no sense with tiling. `wm_capabilities` tells them.
- A floating window has the size it last drew, not the one it was asked for. That way the opposite edge stays still while resizing, and a terminal can round to whole characters.
- A swipe on the touchpad (`input/swipe.rs`) changes the workspace once, as soon as the fingers went far enough, and then the usual animation runs. The picture does not follow the fingers: that would need the windows of two workspaces to be placed at once. The direction does not depend on `natural_scroll`, because the animation always goes along with the fingers. The exception is going around the ends, as with the keys.
- Dragging is not a Smithay `PointerGrab`. `State::drag` is enough, and a lot shorter. Clients do not see the pointer meanwhile.
- Hovering raises nothing. A click, a drag or a direction key does.

- Layers do not use Smithay's `LayerMap`. It places them in the order they were created, so a bar that restarts would end up below a notification, and it calculates with numbers from clients that can overflow. `layout/layers.rs` places the ones that reserve space first.
- `Screen::area` is what layers leave for windows, and `Screen::rect` is everything. Only fullscreen uses the latter.
- A fullscreen window hides all layers except `overlay`, and those that take the keyboard, because typing into something invisible is worse.
- Layers with `on_demand` keyboard get it by a click, and lose it when a window gets the focus in any way.

- Games can lock the pointer or keep it in their window (`input/constraint.rs`). They only get it while their window has both the pointer and the keyboard, so every binding that changes the focus frees the pointer. A game that does not ask for it can still lose the pointer to another output.
- `ext-workspace` is in `protocols/workspaces.rs`, because Smithay has none. Empty workspaces are `hidden` unless they are shown, like in mango. There is one group for each output.

- There is one list of workspaces for all outputs. Each belongs to an output (`[workspaces] outputs`), or stays where it was used last. An empty one without an output opens where the focus is. When an output is unplugged, its workspaces can be opened on another one, and they return with it.
- Layouts, floating windows and layers are calculated from the corner of their output, so moving a workspace needs no correction. `Placed::rect` and `Layer::rect` are in the space that all outputs share.
- Only floating windows and a tile that is being dragged reach into other outputs (`Placed::loose`). Everything else is cut off at the edge, such as the windows of a scroller.
- `tty` draws at the end of each round of the event loop, if something changed and the last picture is on the screen (`Head::dirty` and `Head::waiting`). Nothing runs while another terminal is shown.
- `tty` uses the primary and cursor planes, but no overlay planes: they save little, and drivers have trouble combining them with a cursor.
- Animated cursors only show their first picture, so that waiting costs no power.
- `smithay` needs `unsafe` to make an EGL display and a renderer. That is in one function in `tty.rs`.

- `State::lock` hides everything else at once, in drawing, input and captures. The client hears `locked` only after every output showed such a picture. On a terminal that is not shown, that is right away.
- If the locker dies, the screen turns to the `urgent` colour and stays locked. Another locker can take over, from another terminal.
- While locked, no action runs, not even the built-in quit, since there can be an open shell behind it. Switching terminals still works.
- `unlock_and_destroy` is checked before Smithay sees it. Smithay 0.7.1 sends an error if a client never got the lock, but unlocks anyway, so any program could have opened the screen. Check this again when updating Smithay.
- Menus cannot take the keyboard while locked, because they would get the password.
- `idle-inhibit` only counts for surfaces that can be seen, and not while locked.
- Image capture and gamma control are written by hand, because Smithay 0.7.1 has neither. A capture session keeps its last picture, so it knows what changed, and answers at most once for each picture the output can show.
- Like in sway and mango, every client can use all protocols, also those to capture the screen or read the clipboard.

- `reload` applies everything, or nothing if there is any mistake. What an action changed, such as the layout of a workspace, stays unless that setting changed in the file. An output only goes dark for a moment if its mode changed.
- The file is not watched, because editors save unfinished work too.
- A mode only has its own bindings and Escape, so a typing mistake cannot trap the user in it.
- `ipc.rs` never waits. It drops clients that leave more than 1 MiB unread. Events are compared with the last ones sent before each wait, so nothing else has to announce changes.

- `autostart` only runs with `--session`, so that trying the compositor in a window does not start everything twice.
- `--session` runs `dbus-update-activation-environment` and `systemctl`, which every desktop with systemd has, instead of adding a D-Bus library. Without them it only warns. `chick-session.target` starts the user services that wait for a desktop, as mango does.
- `chick-portal` shares the screen and takes screenshots for other programs. Its files, with the `chick-portals.conf` that names it, are in `crates/chick-portal/data`.
- A window in a scratchpad is on no workspace while it is hidden (`State::scratchpads`). When shown, it is a normal floating window, on whatever workspace has the focus. `Pad::home` is what it was before, for `restore-from-scratchpad`.
- There is no separate state for minimized windows, because mango has none either: `minimized` there is what `move-to-scratchpad` is here. Requests of programs to be minimized are ignored, as by default in mango.
- Rules only look at a window when it opens, so a title that changes later does nothing. Patterns only know `*`, which needs no library.

- X11 windows have the same coordinates as everything else, so menus land in the right place on every output. Menus and tooltips (override-redirect) are on no workspace. They are in `X11::menus`, above all windows, and place themselves.
- The keyboard focus is a `Focus`, not only a surface, because the X server has to know which X11 window has it. An X11 program can only read the clipboard while one has the focus.
- `X11Wm` stays until it says that the connection is gone, and is dropped later from an idle callback: Smithay still uses it right after `disconnected`.
- GTK says that a window has a fixed size only after opening it. `State::float_late` handles that.

- Animations only change the picture (`Placed::motion`, `Screen::switch`, `Screen::closing`). Input, clients and the layout already use the final place, so nothing waits for them.
- `Placed::seen` holds the textures of the last picture, because a client that ends can destroy its surfaces before its window. It keeps no buffers, or clients would run out of them.
- While something moves, each picture asks for the next one (`State::keep_moving`), so animations run at the speed of the output and stop by themselves. Dragging has none, so that it feels direct.
- A window that grows is empty at its edge until it draws in its new size.
- In the overview, windows keep their real size, and only their picture gets smaller (`Placed::card`), so programs do not have to draw again twice. They do not see the pointer, because it would be in the wrong place for them. Menus are closed when it opens, and not drawn.
- The selected window of the overview is not the focus of a workspace (`State::focused_window`). Otherwise, moving the pointer over it would change workspaces and end fullscreen.
- The places in the overview, its letters and what the keys do follow mango 0.18.4 and 0.19.22, without using its code. `workspace last` differs: it always goes to the workspace from before the overview. mango sometimes goes further back.
- The letters are drawn from lines in `label.rs`. A library for text would have to read all fonts at the first `alt+Tab`, and keep them.
- Blur only shows the wallpaper (layers `background` and `bottom`), not the windows below, like `blur_optimized` in mango. It is made again only when the wallpaper changes. Real blur would have to be calculated for every picture. Windows that say they are opaque have none, and neither do bars or menus.
- In a window, the compositor around it draws the cursors that have a name. So a nested test cannot show whether the pointer moves smoothly on hardware: `Backend::draws` tells who draws it.
- Shaders must not use `sin` for random numbers: on AMD it gives nothing useful for large inputs, and a part of the screen turned black.
- The rounded corners are cut in `shaders/rounded.frag`, by the position on the output. Parts of a window that touch no corner are drawn as usual, and a fullscreen window can still go to the screen directly.

## On real hardware
It takes over the terminal if neither `WAYLAND_DISPLAY` nor `DISPLAY` is set. It needs logind or seatd.

```bash
cargo build --release --workspace
```

Then switch to a spare terminal with `ctrl+alt+F3`, log in, go to this folder and run:

```bash
exec env PATH="$PWD/target/release:$PATH" CHICK_LOG=debug chick-wm kitty 2> ~/chick-wm.log
```

`exec` matters for the lock screen: without it, a crash would leave an open shell behind.

`ctrl+alt+shift+q` quits, and `ctrl+alt+F1` goes back to the first terminal. If it hangs, neither works, because it handles the keys itself. Then end it through SSH, so save your work in the other session first.

### Logging in with SDDM
Build everything, and install it in `/usr/local` with the entry for the login screen:

```bash
cargo build --release --workspace
```
```bash
sudo ./install.sh
```

"chick" is then in the list of sessions, next to Mango. Its messages go to `~/.local/share/sddm/wayland-session.log`. Run both again after changing a program. `sudo ./install.sh --remove` undoes it.

`--session` runs what the config lists in `autostart`. In place of the `exec_once` lines for mango:

```toml
autostart = ["chick-paper", "chick-bar", "chick-notify", "chick-idle", "chick-sunset", "firefox"]
```

### Settings
Outputs, mice and touchpads have settings. These match the mango config, for `~/.config/chick/chick-wm.toml`:

```toml
[input]
keyboard_layout = "us,se"
keyboard_options = "grp:alt_shift_toggle"

[input.mouse]
speed = -0.65
acceleration = "flat"

[workspaces]
outputs = { 1 = "HDMI-A-1", 2 = "eDP-1", 3 = "eDP-1", 4 = "eDP-1", 5 = "eDP-1", 6 = "eDP-1", 7 = "eDP-1", 8 = "eDP-1", 9 = "eDP-1" }

[outputs.eDP-1]
mode = "1920x1080@60"
position = [0, 0]

[outputs.HDMI-A-1]
mode = "1920x1080@60"
position = [1920, 0]
```

What to check on hardware after changing this backend:
1. A picture on both monitors, with the right modes and positions, and a visible cursor
2. Keyboard, mouse, touchpad (tapping, scrolling, swiping with three fingers) and caps lock
3. `ctrl+alt+F1` and back, a few times, also with a video playing
4. Unplugging HDMI and plugging it in again, also while another terminal is shown
5. Closing the lid or suspending, and waking up
6. Quitting, which should log out of the terminal, or go back to SDDM
7. `chick-sunset`, also after switching terminals and after unplugging a monitor. Its colours should be gone when it ends.
8. `chick-lock` (set it up first, see its README), with another terminal logged in to be safe. Also: switch terminals and back, unplug a monitor, suspend with `chick-idle` running.
9. Animations and blur: smooth on both monitors, also at different refresh rates, and no use of the CPU afterwards
10. An X11 program, such as Steam, on both monitors
11. Sharing the screen in a browser
12. Changing a mode, position, scale or mouse setting in the config, and then `mod+shift+r`
13. `alt+Tab` on both monitors: smooth, also with a video or a fullscreen game, and swiping meanwhile does nothing

## Testing it without touching the live session
Start a second, headless mango with its own `XDG_RUNTIME_DIR` and without `DBUS_SESSION_BUS_ADDRESS` (otherwise it changes the environment of the user's systemd session):

```bash
env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR=/some/dir WLR_BACKENDS=headless mango -c test.conf
```

Run `chick-wm` in it, press `ctrl+alt+shift+o` for a second output, take pictures with `grim`, and send input with the virtual keyboard and pointer protocols. mango swallows the first key of each new virtual keyboard, so send one that does nothing first.

Without mango, any compositor based on wlroots will do. The overview was tested in wlroots' own example `tinywl`, changed to read keys and pointer motions from a pipe, with pictures from `chick-shot`.

For `chick-lock`, `bwrap --unshare-user --uid 0 --gid 0 --dev-bind / / --bind PAMDIR /etc/pam.d --bind SHADOW /etc/shadow` with a `pam_unix` rule and an own shadow file gives a test password for `root`.

On 2026-12-26, locking the pointer was tried this way with two outputs and small test programs: a Wayland lock, a Wayland confinement and an X11 grab all kept the pointer on the first output, the relative motion went on, and changing the workspace freed it. The user then confirmed on real hardware that a game keeps the pointer.

## Behaviour to match
The user's current config is `~/.config/mango/config.conf`: 9 workspaces each tied to a monitor, tiling with a 0.55 master split, `SUPER`+`hjkl` focus, scratchpads, `us,se` layouts, 5 to 7 px gaps, radius 10, blur, short animations.

## Watch out for
- Never panic on client input. A crash here ends the whole session.
- With session lock, if the locker dies the screen **stays locked**.
- Test on hardware from a spare TTY, and always have a hard-coded quit key.

## Done when
The user can log into it and work a full day.
