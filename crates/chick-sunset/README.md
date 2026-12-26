# chick-sunset

Night light daemon. Replaces: hyprsunset, gammastep.

**Status:** not started

## Goal
Shift screen colour temperature by time of day.

## Protocols
`wlr-gamma-control-unstable-v1`

## Milestones
1. Apply a fixed temperature to all outputs, and restore it on exit
2. Time-based profiles (currently used: normal at 06:00, 4000 K at 21:00)
3. Smooth transitions, plus a manual override

## Watch out for
- Only one client can control an output's gamma. Handle the `failed` event with a clear message.
- Recalculate after suspend and clock changes. Do not trust one long timer.
- Put the temperature and schedule maths in pure functions, with tests.

## Done when
It switches on time, including after a suspend that spans the switch.
