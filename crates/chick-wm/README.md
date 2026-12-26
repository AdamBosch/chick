# chick-wm

Wayland compositor and window manager. Replaces: Hyprland, sway, mango.

**Status:** in progress. Milestones 1 and 2 are done: it runs in a window of another compositor, and is not a session yet.

## Goal
The compositor. It is the largest package by far, so plan on many chats: one milestone each. It does not depend on the other programs and they do not depend on it.

## Built on
`smithay`. Study its `anvil` example and the `niri` and `cosmic-comp` projects for structure. Smithay's API changes between versions, so check the docs for the version in use.

## Structure
- `layout/`: pure logic (tiling, focus, workspaces) with no Smithay types, so it can be unit tested
- `backend/`: `winit` (nested, for development), later `udev` (real hardware)
- `protocols/`: the handlers Smithay calls, `input/`: keyboard, pointer and bindings
- `render.rs`: what is drawn, from front to back
- `state.rs`: everything together. `State::run` does an action, and `State::arrange` puts windows in place after any change
- Later: `ipc/`

## Milestones
1. ~~Nested window that shows a terminal and takes keyboard and mouse input~~ (done)
2. ~~Tiling layout, focus, workspaces, keybinds from config~~ (done)
3. Floating, fullscreen, mouse move and resize
4. Layer shell, so the bar, wallpaper and launcher work
5. Real hardware: DRM, libinput, session handling, multiple monitors and hotplug
6. Session lock, idle notify, gamma control, data control, image capture, ext-workspace: everything the other packages use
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
| `mod+n` | `layout next` |
| `mod+1` to `9`, `mod+shift+1` to `9` | `workspace`, `move-to-workspace` |
| `mod+Tab`, `mod+ctrl+Left/Right` | `workspace last`, `workspace previous/next` |
| `ctrl+alt+shift+q` | Always quits, and cannot be changed |

Not there yet:
- Actions for later milestones are accepted in the config, but only log a warning: floating, fullscreen, maximized, outputs, scratchpads, modes and reload.
- Dialogs are tiled like other windows until there is floating (milestone 3).
- `chick-launch`, `chick-bar` and `chick-paper` need layer shell (milestone 4).
- The icon under the pointer during drag and drop is not drawn.

## Decisions
- Bindings are `chick_ipc::Action`s in their text form, so the config, `chickctl` and the coming IPC server share one list.
- Smithay comes from crates.io (0.7.1), not from git. Its default features are off, see the root `Cargo.toml`.
- No `Space` from Smithay. The layout already knows where windows are, so `State::placed` is enough.
- `Display` stays in `main`, which handles client messages after each wake-up. The usual way, inside the event source, needs `unsafe`.
- It only draws when something changed. If a client asks for a frame but changed nothing, a timer answers it, or the two would keep each other busy.
- Hidden and off-screen windows get no frame callbacks and the `suspended` state, so they can stop drawing.
- A window that is partly off-screen is not focused by hovering, only by a click. Focusing it scrolls, which would bring the next one under the pointer, and so on.
- Bindings use the key without modifiers, and fall back to a Latin layout, so they work with `us,se` in both.

## Testing it without touching the live session
Start a second, headless mango with its own `XDG_RUNTIME_DIR` and without `DBUS_SESSION_BUS_ADDRESS` (otherwise it changes the environment of the user's systemd session):

```bash
env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR=/some/dir WLR_BACKENDS=headless mango -c test.conf
```

Run `chick-wm` in it, take pictures with `grim`, and send input with the virtual keyboard and pointer protocols.

## Behaviour to match
The user's current config is `~/.config/mango/config.conf`: 9 workspaces each tied to a monitor, tiling with a 0.55 master split, `SUPER`+`hjkl` focus, scratchpads, `us,se` layouts, 5 to 7 px gaps, radius 10, blur, short animations.

## Watch out for
- Never panic on client input. A crash here ends the whole session.
- With session lock, if the locker dies the screen **stays locked**.
- Test on hardware from a spare TTY, and always have a hard-coded quit key.

## Done when
The user can log into it and work a full day.
