# chick-idle

Idle daemon. Replaces: hypridle, swayidle.

**Status:** usable (milestones 1 to 4 done, real suspend not tried)

## Goal
Run commands after inactivity, and lock before the machine sleeps.

## Protocols and services
- `ext-idle-notify-v1`
- systemd-logind over D-Bus: `PrepareForSleep`, session `Lock` and `Unlock`, delay inhibitors

## Milestones
1. ~~Timeouts with `on_timeout` and `on_resume` commands~~ (done)
2. ~~Run `before_sleep` (currently the only one used: lock) and `after_sleep`~~ (done)
3. ~~React to `loginctl lock-session`~~ (done)
4. ~~Optional: per-listener "only on battery"~~ (done)

## Watch out for
- **Lock before sleep:** hold a logind delay inhibitor, start the locker, wait for its ready signal, then release the inhibitor. See the lock contract in `chick-lock`. Allow for logind's time limit (`InhibitDelayMaxSec`).
- Take a new inhibitor after every resume.
- Never start a second locker while one is running.

## Done when
Suspending always shows the lock screen on wake, with no flash of the desktop.

## Using it
```bash
cargo run --release -p chick-idle
```

The config is `~/.config/chick/chick-idle.toml`, or the file given with `--config`. Without one, it only locks before sleep and on `loginctl lock-session`:

```toml
lock = "chick-lock --ready-fd $READY_FD"
before_sleep = "" # sleep also waits for this to end
after_sleep = ""
on_unlock = ""    # for `loginctl unlock-session`
```

There are no listeners by default. An example:

```toml
[[listeners]]
timeout = 300 # seconds
on_timeout = "brightnessctl -s set 10%"
on_resume = "brightnessctl -r"
only_on_battery = true # false by default

[[listeners]]
timeout = 600
on_timeout = "loginctl lock-session"
```

- The default needs `chick-lock` to be set up, see its README. Until then, set `lock = "swaylock -f"`. Otherwise nothing locks the screen, and an error is logged.
- Commands are run by `sh`. An empty one does nothing.
- A locker is ready when it writes a newline to `$READY_FD`, or when its command ends with success, as `swaylock -f` does. A locker that does neither (`swaylock` without `-f`) makes every sleep wait until logind gives up, after 5 seconds by default.
- The `lock` command must not leave other programs running in the background. They could be taken for the locker, and then nothing locks until they end.
- To lock from a timeout or a key binding, use `loginctl lock-session` instead of starting the locker. Only then does this program know that it is running.
- After changing the config, reload with `pkill -HUP chick-idle`. If it has a mistake, the old one stays and the error is logged.
- On a reload and on exit, `on_resume` runs for timeouts that were reached.
- As a systemd service it needs `KillMode=process`. Otherwise stopping it also kills the locker, and the screen stays locked with no way to unlock.

## Decisions
- The rules for locking and sleeping are in `session.rs`, which does no input or output.
- There is no time limit of our own for the locker. logind has one, and giving up earlier would only make an unlocked sleep more likely.
- If a locker fails, the machine still sleeps, and the error is logged.
- If the screen is unlocked just as the machine goes to sleep, it is locked again, once.
- A locker in the background is followed through `$READY_FD`: as long as some process has it open, the locker is running.
- `only_on_battery` is checked when the timeout is reached. Pulling the plug later, while still idle, does not start the command.
- It uses `chick-ui` for the connection and event loop, like `chick-sunset`. `zbus` runs on a thread of its own and sends events over a channel.
- Signals are caught with `signal-hook`. Those of `calloop` are blocked for the whole program, and commands would inherit that.
- Only one copy runs per session, held by a lock file in `$XDG_RUNTIME_DIR/chick`.
- Only the first seat is watched.

## Testing
`tests/daemon.rs` runs the program against a fake compositor and a fake logind on a private bus. It needs `dbus-daemon`. It covers timeouts, reloading, locking before sleep and on request, both kinds of locker, and a locker that fails.

On 2026-12-26, seen with the real logind: finding the session, and taking and releasing the inhibitor. Seen in a headless mango: a timeout of 1 second fired and was undone on exit, the same as with `swayidle`, and `only_on_battery` was skipped on mains power. `swaylock -f` keeps `$READY_FD` open until it ends. While idle it used no CPU and never woke up in 10 seconds.

On the same day the user used it on the real `chick-wm` session with `chick-lock`, and reported that locking and unlocking work.

Not tried: a real suspend, a timeout on the live session (neither this nor `swayidle` fired there, so it was in use or something kept it awake), running on battery, and a compositor other than mango.
