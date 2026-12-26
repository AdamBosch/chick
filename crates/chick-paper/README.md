# chick-paper

Wallpaper daemon. Replaces: hyprpaper, swaybg.

**Status:** not started

## Goal
Show a wallpaper on every output. This is the first program to build because it proves `chick-ui` works.

## Protocols
`wlr-layer-shell-unstable-v1` (background layer)

## Milestones
1. One image on all outputs, with fill, fit, centre and tile modes
2. Per-output images, hotplug and correct scaling
3. Change wallpaper at runtime (own small socket or `SIGHUP` reload)
4. Optional: cycling on a timer, and a fade between images

## Watch out for
- Decode and scale once per output size, then drop the full-size image from memory.
- Set an empty input region so clicks go through.

## Done when
It stays up through unplugging a monitor, and uses no CPU when idle.
