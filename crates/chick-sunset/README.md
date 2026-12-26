# chick-sunset

Night light daemon. Replaces: hyprsunset, gammastep.

**Status:** usable (milestones 1 to 3 done, suspend not tried)

## Goal
Shift screen colour temperature by time of day.

## Protocols
`wlr-gamma-control-unstable-v1`

## Milestones
1. ~~Apply a fixed temperature to all outputs, and restore it on exit~~ (done)
2. ~~Time-based profiles (currently used: normal at 06:00, 4000 K at 21:00)~~ (done)
3. ~~Smooth transitions, plus a manual override~~ (done)

## Watch out for
- Only one client can control an output's gamma. Handle the `failed` event with a clear message.
- Recalculate after suspend and clock changes. Do not trust one long timer.
- Put the temperature and schedule maths in pure functions, with tests.

## Done when
It switches on time, including after a suspend that spans the switch.

## Using it
Stop other night lights first (wlsunset, gammastep, hyprsunset), because only one program can control an output.

```bash
cargo run --release -p chick-sunset
```

The config is `~/.config/chick/chick-sunset.toml`, or the file given with `--config`. Without one, these are the defaults:

```toml
transition = 60 # seconds, starting at the time of the profile

[[profiles]]
time = "06:00"     # local time, lasts until the next profile
temperature = 6500 # kelvin, 1700 to 10000, 6500 (the default) is normal
gamma = 1.0        # 0.3 to 3, lower makes the mid-tones darker

[[profiles]]
time = "21:00"
temperature = 4000
```

- Any number of profiles is fine. Setting `profiles` replaces both defaults. With a single one, the look never changes.
- `chick-sunset set 3500`, `set off` and `set auto` change the running program, for example from a key binding. An override lasts until `set auto` or a restart. `--set` starts with one.
- After changing the config, reload with `pkill -HUP chick-sunset`. If it has a mistake, the old one stays and the error is logged. This also tries again to get outputs that another program had.
- If no output can be controlled at the start, it exits with an error. If only some can, it warns and carries on.

## Decisions
- It uses `chick-ui` for the connection, outputs and event loop, although it draws nothing.
- The timer (`WallTimer` in `chick-common`) is a `timerfd` on the wall clock, which also fires after a suspend and when the clock is changed. `calloop` timers stand still during a suspend. The look is always worked out from the current time alone.
- It wakes at least once an hour, only to notice a new time zone.
- `set` uses a datagram socket in `$XDG_RUNTIME_DIR/chick`, not `chick-ipc`, because only this program uses both ends. The socket also stops a second copy from starting. Signals, as in `chick-paper`, cannot carry a temperature.
- `jiff` is used for time zones and daylight saving. In version 1.0, `Zoned` was renamed to `ZonedDateTime`.
- Restoring needs no code: the compositor does it when the connection closes, also after a crash.

## Testing
A headless mango has no gamma tables, so `tests/daemon.rs` runs the program against a small fake compositor. It covers switching at 21:00 with a transition, restoring on exit, staying idle, overrides, reloading, plugging outputs in and out, and outputs taken by another program.

On 2026-12-26, on the live mango session with both real monitors: it got control of both (4096 gamma steps each), 4000 K and `set off` were accepted without an error, it exited cleanly, and `wlsunset` could take over again. Also seen there: the error while `wlsunset` was running. In a headless mango: the error when gamma is not supported.

The user confirmed that the colours looked good. Screenshots do not show gamma, so this always needs someone to look. Not tried: a scheduled switch on a real screen, a real suspend, changing the clock, and a compositor other than mango.
