# chick-portal

Desktop portal backend. Replaces: xdg-desktop-portal-hyprland, xdg-desktop-portal-wlr.

**Status:** not started

## Goal
Let sandboxed apps and browsers take screenshots and share the screen. Build this last.

## Protocols and services
- `org.freedesktop.impl.portal.ScreenCast` and `.Screenshot` over D-Bus
- PipeWire for video, `ext-image-copy-capture-v1` for frames

The `xdg-desktop-portal` frontend itself stays as a system dependency.

## Milestones
1. Screenshot portal, reusing the capture code from `chick-shot`
2. Screen sharing of one output through shared memory
3. Picker for outputs and windows
4. DMA-BUF frames, for speed
5. Remember permission with restore tokens

## Watch out for
- Always ask the user before sharing. Never share by default.
- It needs a `.portal` file and a `chick-portals.conf`. Keep them in this crate.
- When a second program needs the capture code, move it from `chick-shot` into a shared crate.

## Suggested crates
`zbus`, `pipewire`

## Done when
Screen sharing works in Brave and Discord.
