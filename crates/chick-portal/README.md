# chick-portal

Desktop portal backend. Replaces: xdg-desktop-portal-hyprland, xdg-desktop-portal-wlr.

**Status:** all milestones done, not yet installed or used in a real session

## Goal
Let sandboxed apps and browsers take screenshots and share the screen. Build this last.

## Protocols and services
- `org.freedesktop.impl.portal.ScreenCast` (version 6) and `.Screenshot` (version 3) over D-Bus
- PipeWire for video, `ext-image-copy-capture-v1` for frames
- `ext-foreign-toplevel-list-v1` to share windows, `linux-dmabuf-v1` for buffers on the GPU, `wlr-layer-shell-unstable-v1` for the picker

The `xdg-desktop-portal` frontend itself stays as a system dependency.

## Milestones
1. ~~Screenshot portal, reusing the capture code from `chick-shot`~~ (done, also picks colours)
2. ~~Screen sharing of one output through shared memory~~ (done)
3. ~~Picker for outputs and windows~~ (done)
4. ~~DMA-BUF frames, for speed~~ (done, but `chick-wm` does not offer them yet)
5. ~~Remember permission with restore tokens~~ (done)

## Watch out for
- Always ask the user before sharing. Never share by default.
- It needs a `.portal` file and a `chick-portals.conf`. They are in `data`.
- The frontend asks for permission itself before a screenshot that is not interactive, and then sets `permission_store_checked`. Without that option, the picker has to ask.
- Some programs wrap each value of a PipeWire format in a choice of one thing (`ChoiceEnum::None`).

## Done when
Screen sharing works in Brave and Discord.

## Using it
There is nothing to run by hand. D-Bus starts it when a program wants something. To install it, build with `cargo build --release --workspace`, and then:

```bash
sudo install -Dm755 -t /usr/local/bin target/release/chick-{portal,shot}
```
```bash
sudo install -Dm644 -t /usr/local/share/xdg-desktop-portal/portals crates/chick-portal/data/chick.portal
```
```bash
sudo install -Dm644 -t /usr/local/share/xdg-desktop-portal crates/chick-portal/data/chick-portals.conf
```
```bash
sudo install -Dm644 -t /usr/local/share/dbus-1/services crates/chick-portal/data/org.freedesktop.impl.portal.desktop.chick.service
```
```bash
sudo install -Dm644 -t /usr/local/lib/systemd/user crates/chick-portal/data/chick-portal.service
```

Log out and in again afterwards. This changes nothing for other desktops, because `chick-portals.conf` only counts while `XDG_CURRENT_DESKTOP` is `chick`. To use it on another one, name `chick` for `org.freedesktop.impl.portal.ScreenCast` and `org.freedesktop.impl.portal.Screenshot` in `~/.config/xdg-desktop-portal/portals.conf`.

- In the picker, choose with the arrow keys and Enter, or with a click. Escape and the right button refuse. Nothing is selected at first, and answers in the first half second do not count, so that typing somewhere else cannot share anything.
- Space, or a click on the box, changes whether the program may share the same thing again without asking. The box is only there if the program wants that. "Until the program ends" is ticked at first, because browsers ask twice in a row: for the preview, and for the real thing. "Always" is not.
- "Select an area" for a screenshot is only offered if `chick-shot` is installed.
- `CHICK_LOG=debug` shows the formats and buffers that were agreed on, and `trace` shows every picture.

## Decisions
- The capture code of `chick-shot` moved to `chick_ui::capture`. It takes single pictures and copies them, so streams have their own code in `src/cast`.
- Areas are selected by running `chick-shot --select`, because programs do not depend on each other's crates.
- Each stream has a thread with its own connections to Wayland and PipeWire. A problem with one does not touch the others, and nothing is left when it ends.
- The compositor writes straight into the buffers that the other program reads, both in shared memory and on the GPU. Nothing is copied here.
- The compositor only answers when something changed, so a still screen costs nothing. A new watcher gets a picture at once, because a new capture session is opened for it.
- After the last picture, PipeWire is run three more times within about a second (`REMINDERS`). Otherwise a watcher that was not ready would stay without that picture until the screen changes.
- GPU buffers are offered first, and shared memory if that fails. Which layout works is found out by allocating one (`Allocator::try_modifiers`).
- A permission is for exactly one output (name and description) or one window (its identifier). If that is gone, the picker asks again. Windows get a new identifier when they are opened again.
- One thing can be shared at a time in each session (`multiple` is ignored). The pointer is part of the picture or not there. It is not sent separately.
- There is no sign on the screen that something is shared. Browsers have their own.
- Screenshots go to `$XDG_RUNTIME_DIR/chick/screenshots`, which only the user can read. Those older than a day are deleted when the next one is taken.
- It ends when the compositor or the bus does. D-Bus starts it again when it is needed.
- `unsafe` is only in `src/cast/stream.rs`, because the PipeWire crate has no safe way to bring your own buffers.
- There is no config file, because there is nothing to set. The picker uses `theme.toml`.

## Testing
On 2026-12-26, seen working through the real `xdg-desktop-portal` 1.22.2 and PipeWire 1.6.12, on a D-Bus, PipeWire and headless mango of their own:

- Brave (Chromium 159) and Firefox 162 showed live video of the screen, through GPU buffers with a compressed layout (two planes). Brave asked once, and not again for the real thing.
- GStreamer got exactly the same pixels as `grim`, through shared memory and through two GPU layouts with one plane. It cannot use layouts with two planes, but that is not our fault.
- Sharing a window, resizing it while it is shared, and the end of sharing when it is closed.
- Restore tokens that work without a question, and a box without a tick that gives none.
- Refusing, closing the session, and a program that ends while the picker is open.
- 0 CPU ticks and no wakeups in 5 seconds, both unused and while a program watches a still screen.
- Interactive screenshots of a screen, a window and an area, and picking a colour.

In `chick-wm`, in a window inside that mango: an output with the right pixels, and a window, both through shared memory.

`tests/portal.rs` runs the program against a fake compositor, on a D-Bus of its own. It covers the picker, permissions, screenshots and colours, but not PipeWire.

Not tried:

- Discord, which is built on the same code as Brave.
- An installed copy: the files in `data` were used from a test folder, and `chick-portal.service` not at all.
- The question of the frontend itself before a screenshot that is not interactive. The answer after it was tested by calling the portal directly.
- Real monitors, a rotated output, colours with 10 bits, a locked screen, more than one GPU, and long calls.
