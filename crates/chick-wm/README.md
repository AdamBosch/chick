# chick-wm

Wayland compositor and window manager. Replaces: Hyprland, sway, mango.

**Status:** in progress. Milestones 1 to 5 are done, and ext-workspace from 6. The user ran it from a spare TTY on 2026-12-26 and reported that it works, without saying which points under "On real hardware" were tried. Several outputs were also tested in a split window.

## Goal
The compositor. It is the largest package by far, so plan on many chats: one milestone each. It does not depend on the other programs and they do not depend on it.

## Built on
`smithay`. Study its `anvil` example and the `niri` and `cosmic-comp` projects for structure. Smithay's API changes between versions, so check the docs for the version in use.

## Structure
- `layout/`: pure logic (tiling, floating, fullscreen, focus, workspaces) with no Smithay types, so it can be unit tested
- `backend/`: `winit` (nested, for development), `tty` (real hardware: DRM, libinput and the session) and `devices` (settings of mice and touchpads)
- `screen.rs`: outputs, what is on them, and adding and removing them. `cursor.rs`: cursor themes, for `tty`
- `protocols/`: the handlers Smithay calls, `input/`: keyboard, pointer and bindings. `input/drag.rs` moves and resizes windows with the mouse
- `render.rs`: what is drawn, from front to back
- `state.rs`: everything together. `State::run` does an action, and `State::arrange` puts windows in place after any change
- Later: `ipc/`

## Milestones
1. ~~Nested window that shows a terminal and takes keyboard and mouse input~~ (done)
2. ~~Tiling layout, focus, workspaces, keybinds from config~~ (done)
3. ~~Floating, fullscreen, mouse move and resize~~ (done)
4. ~~Layer shell, so the bar, wallpaper and launcher work~~ (done)
5. ~~Real hardware: DRM, libinput, session handling, multiple monitors and hotplug~~ (done)
6. Session lock, idle notify, gamma control, data control, image capture, ~~ext-workspace~~ (done): everything the other packages use
7. IPC server through `chick-ipc`, and live config reload
8. XWayland
9. Looks: rounded corners, blur, animations
10. Session entry for the login manager

## Using it
```bash
cargo run -p chick-wm -- kitty
```

[example.toml](example.toml) has every setting with its default. Colours and the border width come from `theme.toml`.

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
| `mod+v` | `toggle-floating` |
| `mod+f`, `mod+shift+f` | `toggle-maximized`, `toggle-fullscreen` |
| `mod+n` | `layout next` |
| `mod+1` to `9`, `mod+shift+1` to `9` | `workspace`, `move-to-workspace` |
| `mod+comma/period`, `mod+shift+comma/period` | `focus-output previous/next`, `move-to-output previous/next` |
| `mod+Tab`, `mod+ctrl+Left/Right` | `workspace last`, `workspace previous/next` |
| `ctrl+alt+shift+q` | Always quits, and cannot be changed |
| `ctrl+alt+F1` to `F12` | Another virtual terminal, when not in a window |
| `ctrl+alt+shift+o` | Only in a window: splits it into two outputs, or removes the second one |

With the mouse, which cannot be changed yet apart from `mod`:
- `mod+left` moves a window. A tile swaps with the one it is dropped on.
- Both work across outputs. The focus follows the pointer to another output, and actions that change the output bring the pointer along.
- `mod+right` resizes from the closest corner. Between tiles, the closest borders move.
- Title bars and edges that programs draw themselves work too.

Dialogs and windows with a fixed size float by themselves.

Not there yet:
- Actions for later milestones are accepted in the config, but only log a warning: scratchpads, modes and reload.
- No rules to float certain programs, or to put them on a workspace.
- Touchpad gestures, touchscreens and tablets do nothing. Outputs cannot be rotated.
- Only one GPU is used. Monitors on a second one stay dark.
- The icon under the pointer during drag and drop is not drawn.

## Decisions
- Bindings are `chick_ipc::Action`s in their text form, so the config, `chickctl` and the coming IPC server share one list.
- Smithay comes from crates.io (0.7.1), not from git. Its default features are off, see the root `Cargo.toml`.
- No `Space` from Smithay. The layout already knows where windows are, so `Screen::placed` is enough.
- `Display` stays in `main`, which handles client messages after each wake-up. The usual way, inside the event source, needs `unsafe`.
- It only draws when something changed. If a client asks for a frame but changed nothing, a timer answers it, or the two would keep each other busy.
- Hidden and off-screen windows get no frame callbacks and the `suspended` state, so they can stop drawing.
- A window that is partly off-screen is not focused by hovering, only by a click. Focusing it scrolls, which would bring the next one under the pointer, and so on.
- Bindings use the key without modifiers, and fall back to a Latin layout, so they work with `us,se` in both.

- A fullscreen or maximized window hides all others, which then stop drawing. Focusing or opening a tiled window ends it, because that one would be invisible. Floating windows that open or get the focus later show on top, so dialogs work.
- Programs can ask for fullscreen, but not to be maximized: many do that at every start, which makes no sense with tiling. `wm_capabilities` tells them.
- A floating window has the size it last drew, not the one it was asked for. That way the opposite edge stays still while resizing, and a terminal can round to whole characters.
- Dragging is not a Smithay `PointerGrab`. `State::drag` is enough, and a lot shorter. Clients do not see the pointer meanwhile.
- Hovering raises nothing. A click, a drag or a direction key does.

- Layers do not use Smithay's `LayerMap`. It places them in the order they were created, so a bar that restarts would end up below a notification, and it calculates with numbers from clients that can overflow. `layout/layers.rs` places the ones that reserve space first.
- `Screen::area` is what layers leave for windows, and `Screen::rect` is everything. Only fullscreen uses the latter.
- A fullscreen window hides all layers except `overlay`, and those that take the keyboard, because typing into something invisible is worse.
- Layers with `on_demand` keyboard get it by a click, and lose it when a window gets the focus in any way.

- `ext-workspace` is in `protocols/workspaces.rs`, because Smithay has none. Empty workspaces are `hidden` unless they are shown, like in mango. There is one group for each output.

- There is one list of workspaces for all outputs. Each belongs to an output (`[workspaces] outputs`), or stays where it was used last. An empty one without an output opens where the focus is. When an output is unplugged, its workspaces can be opened on another one, and they return with it.
- Layouts, floating windows and layers are calculated from the corner of their output, so moving a workspace needs no correction. `Placed::rect` and `Layer::rect` are in the space that all outputs share.
- Only floating windows and a tile that is being dragged reach into other outputs (`Placed::loose`). Everything else is cut off at the edge, such as the windows of a scroller.
- `tty` draws at the end of each round of the event loop, if something changed and the last picture is on the screen (`Head::dirty` and `Head::waiting`). Nothing runs while another terminal is shown.
- `tty` uses the primary and cursor planes, but no overlay planes: they save little, and drivers have trouble combining them with a cursor.
- Animated cursors only show their first picture, so that waiting costs no power.
- `smithay` needs `unsafe` to make an EGL display and a renderer. That is in one function in `tty.rs`.

## On real hardware
It takes over the terminal if neither `WAYLAND_DISPLAY` nor `DISPLAY` is set. It needs logind or seatd.

```bash
cargo build --release --workspace
```

Then switch to a spare terminal with `ctrl+alt+F3`, log in, go to this folder and run:

```bash
env PATH="$PWD/target/release:$PATH" RUST_LOG=info,chick_wm=debug chick-wm kitty 2> ~/chick-wm.log
```

`ctrl+alt+shift+q` quits, and `ctrl+alt+F1` goes back to the first terminal. If it hangs, neither works, because it handles the keys itself. Then end it through SSH, so save your work in the other session first.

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
2. Keyboard, mouse, touchpad (tapping, scrolling) and caps lock
3. `ctrl+alt+F1` and back, a few times, also with a video playing
4. Unplugging HDMI and plugging it in again, also while another terminal is shown
5. Closing the lid or suspending, and waking up
6. Quitting, which should bring the text of the terminal back

## Testing it without touching the live session
Start a second, headless mango with its own `XDG_RUNTIME_DIR` and without `DBUS_SESSION_BUS_ADDRESS` (otherwise it changes the environment of the user's systemd session):

```bash
env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR=/some/dir WLR_BACKENDS=headless mango -c test.conf
```

Run `chick-wm` in it, press `ctrl+alt+shift+o` for a second output, take pictures with `grim`, and send input with the virtual keyboard and pointer protocols.

## Behaviour to match
The user's current config is `~/.config/mango/config.conf`: 9 workspaces each tied to a monitor, tiling with a 0.55 master split, `SUPER`+`hjkl` focus, scratchpads, `us,se` layouts, 5 to 7 px gaps, radius 10, blur, short animations.

## Watch out for
- Never panic on client input. A crash here ends the whole session.
- With session lock, if the locker dies the screen **stays locked**.
- Test on hardware from a spare TTY, and always have a hard-coded quit key.

## Done when
The user can log into it and work a full day.
