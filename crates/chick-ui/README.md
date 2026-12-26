# chick-ui

Wayland client toolkit: surfaces, input and drawing.

**Status:** not started

## Goal
The common base for everything that draws on screen: bar, wallpaper, lock, launcher, notifications, screenshot selection.

## Scope
- Connection, registry, outputs (including hotplug), seats, keyboard and pointer
- Layer-shell surfaces, and session-lock surfaces for `chick-lock`
- Shared-memory buffers, integer and fractional scaling
- Drawing: filled and rounded rectangles, borders, images, shaped text
- A `calloop` event loop that programs can add their own timers and sockets to

Keep it a thin toolkit. Do not build a general widget framework: add a widget only when a second program needs it.

## Suggested crates
`smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`

## Protocols
`wlr-layer-shell-unstable-v1`, `ext-session-lock-v1`, `wp-fractional-scale-v1`, `wp-viewporter`, `wp-cursor-shape-v1`

## Milestones
1. A solid-colour layer surface on every output, surviving hotplug (as an example in `examples/`)
2. Correct scaling
3. Shapes, images and text
4. Pointer and keyboard events, including key repeat and layout switching
5. Session-lock surfaces (can wait for `chick-lock`)

## Done when
The examples look sharp on both monitors, and idle programs use no CPU: redraw only when something changed.
