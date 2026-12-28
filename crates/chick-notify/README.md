# chick-notify

Notification daemon. Replaces: mako, dunst.

**Status:** usable (milestones 1 to 4 done)

## Goal
Receive and show desktop notifications.

## Protocols and services
`org.freedesktop.Notifications` on the session D-Bus, `wlr-layer-shell-unstable-v1`, and `xdg-activation-v1` if there is one

## Milestones
1. ~~D-Bus service: notify, close, capabilities, replacing by ID~~ (done)
2. ~~Draw a stack of notifications with timeout and click to dismiss~~ (done)
3. ~~Urgency styles, icons and images, body markup~~ (done)
4. ~~Actions, plus history and do-not-disturb~~ (done)

## Watch out for
- Only one program can own the D-Bus name. Develop inside `dbus-run-session` so mako is left alone.
- Text comes from any app. Limit its size and tolerate broken markup.

## Done when
`notify-send` with every urgency, icons, replacement and actions behaves as it does with mako.

## Using it
Stop the other notification daemon first (mako, dunst), because only one can have the D-Bus name.

```bash
cargo run --release -p chick-notify
```

- Left click uses the default action, or closes the notification if it has none. Right click closes it. Other actions are buttons.
- `chick-notify dismiss [all]`, `invoke [ACTION]`, `restore`, `history` and `dnd [on|off|toggle]` talk to the running program, for example from a key binding. See `--help`.
- Do-not-disturb hides all but critical notifications. Their time runs on, and then they go to the history.
- After changing the config or the theme, reload with `pkill -HUP chick-notify`. If a file has a mistake, the old settings stay and the error is logged.

The config is `~/.config/chick/chick-notify.toml`, or the file given with `--config`. These are the defaults:

```toml
position = "top-right"   # or top-left, top, bottom-left, bottom, bottom-right
# output = "eDP-1"       # without it, the compositor chooses
above_fullscreen = false
width = 360              # logical pixels, as all sizes
margin = 10              # to the edges of the screen
gap = 8                  # between notifications
max_visible = 5          # the rest is only counted
body_lines = 6
icon_size = 48           # 0 to 64, 0 shows no icons
icon_theme = "Adwaita"
history = 20

[low]                    # also [normal] and [critical]
timeout = 5              # seconds, 0 is never, which is the default for critical
# background, text and border are colours, by default from theme.toml
```

## Decisions
- `Store` (`store.rs`) holds everything about notifications and is shared by two threads. The D-Bus thread (`service.rs`) changes it and pings the event loop. The main thread then makes the screen and the timer follow it in `sync`, and wakes the D-Bus thread, which sends the signals that are in the store.
- Commands use a D-Bus interface of our own, `org.chick.Notify` at `/org/chick/Notify`, on the same bus name. Its property `DoNotDisturb` announces changes, so `chick-bar` can show it.
- All notifications share one surface, so the gaps between them also catch clicks.
- Critical ones come first, then the newest. The first is the closest to the edge of the screen.
- An unknown `replaces_id` is used as the new ID, as the specification says and scripts expect. mako gives out another one.
- Unknown tags and broken markup are shown as plain text. Links are underlined but cannot be opened, so `body-hyperlinks` is not announced.
- `resvg` is used because many icon themes only have SVG files. SVG icons may not load other files. Icon lookup is in `chick_ui::icon`, shared with `chick-launch`. Only the raw images that come over D-Bus are decoded here, in `icon.rs`.
- Notifications are kept only in memory, and their text is never logged.
- A click on an action first asks the compositor for an activation token and sends it as `ActivationToken`, so that the program can take the focus. The notification stays until the token is there, because compositors only give one to a surface that has the pointer. Without the protocol, the action is sent at once.
- `chick-notify invoke` sends no token, because there is no click to prove that the user did it. The program may then not get the focus.
- Not covered: sounds and animated images.

## Testing
`tests/daemon.rs` runs the program on a D-Bus of its own against a fake compositor. It covers replacing, expiring, closing, clicks on notifications and buttons, activation tokens, all commands, malformed requests, a flood, outputs that come and go, reloading, a second copy, and losing the bus.

On 2026-12-26, seen in a headless mango with `notify-send`: all urgencies, icons by name (PNG, SVG and symbolic) and by path, markup, progress, buttons, the count of hidden ones, do-not-disturb, expiry, `history`, `invoke`, the bottom position, and scales 1 and 1.5. While idle with a notification on screen it used no CPU, and about 33 MB of memory (debug build).

On the same day, on the live mango session with two monitors, in place of mako for under a minute: it took over the D-Bus name, showed up on the focused monitor (`HDMI-A-1`), the user clicked "It works" with a real mouse, `notify-send` got that action, it exited cleanly, and mako could take over again. The release build used about 15 MB of memory.

On 2026-12-28, seen in a headless sway: urgencies, markup, progress and buttons looked the same as before the D-Bus work moved to one thread. A release build had 2 threads (4 before), and replacing a notification took about 1.4 ms of CPU time.

Activation, seen in a headless mango with a virtual pointer and two test windows: the token of a click moved the focus to the other window, and a made-up token did not. Not tried with real programs, which must support the signal themselves.

Not tried: longer daily use, images sent by real programs such as browsers, unplugging a real monitor, and a compositor other than mango.
