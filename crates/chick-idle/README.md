# chick-idle

Idle daemon. Replaces: hypridle, swayidle.

**Status:** not started

## Goal
Run commands after inactivity, and lock before the machine sleeps.

## Protocols and services
- `ext-idle-notify-v1`
- systemd-logind over D-Bus: `PrepareForSleep`, session `Lock` and `Unlock`, delay inhibitors

## Milestones
1. Timeouts with `on_timeout` and `on_resume` commands
2. Run `before_sleep` (currently the only one used: lock) and `after_sleep`
3. React to `loginctl lock-session`
4. Optional: per-listener "only on battery"

## Watch out for
- **Lock before sleep:** hold a logind delay inhibitor, start the locker, wait for its ready signal, then release the inhibitor. See the lock contract in `chick-lock`. Allow for logind's time limit (`InhibitDelayMaxSec`).
- Take a new inhibitor after every resume.
- Never start a second locker while one is running.

## Suggested crates
`zbus`, `wayland-client`, `wayland-protocols`, `calloop`

## Done when
Suspending always shows the lock screen on wake, with no flash of the desktop.
