# chick-notify

Notification daemon. Replaces: mako, dunst.

**Status:** not started

## Goal
Receive and show desktop notifications.

## Protocols and services
`org.freedesktop.Notifications` on the session D-Bus, and `wlr-layer-shell-unstable-v1`

## Milestones
1. D-Bus service: notify, close, capabilities, replacing by ID
2. Draw a stack of notifications with timeout and click to dismiss
3. Urgency styles, icons and images, body markup
4. Actions, plus history and do-not-disturb

## Watch out for
- Only one program can own the D-Bus name. Develop inside `dbus-run-session` so mako is left alone.
- Text comes from any app. Limit its size and tolerate broken markup.
- Prior work: `../../../notification_manager/rust-dbus-daemon` is an earlier D-Bus daemon by the user. Look at it first.

## Suggested crates
`zbus`

## Done when
`notify-send` with every urgency, icons, replacement and actions behaves as it does with mako.
