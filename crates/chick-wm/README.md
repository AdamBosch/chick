# chick-wm

Wayland compositor and window manager. Replaces: Hyprland, sway, mango.

**Status:** not started

## Goal
The compositor. It is the largest package by far, so plan on many chats: one milestone each. It does not depend on the other programs and they do not depend on it.

## Built on
`smithay`. Study its `anvil` example and the `niri` and `cosmic-comp` projects for structure. Smithay's API changes between versions, so check the docs for the version in use.

## Structure
- `layout/`: pure logic (tree, tiling, focus, workspaces) with no Smithay types, so it can be unit tested
- `backend/`: `winit` (nested, for development) and `udev` (real hardware)
- `protocols/`, `input/`, `render/`, `ipc/`

## Milestones
1. Nested window that shows a terminal and takes keyboard and mouse input
2. Tiling layout, focus, workspaces, keybinds from config
3. Floating, fullscreen, mouse move and resize
4. Layer shell, so the bar, wallpaper and launcher work
5. Real hardware: DRM, libinput, session handling, multiple monitors and hotplug
6. Session lock, idle notify, gamma control, data control, image capture, ext-workspace: everything the other packages use
7. IPC server through `chick-ipc`, and live config reload
8. XWayland
9. Looks: rounded corners, blur, animations
10. Session entry for the login manager

## Behaviour to match
The user's current config is `~/.config/mango/config.conf`: 9 workspaces each tied to a monitor, tiling with a 0.55 master split, `SUPER`+`hjkl` focus, scratchpads, `us,se` layouts, 5 to 7 px gaps, radius 10, blur, short animations.

## Watch out for
- Never panic on client input. A crash here ends the whole session.
- With session lock, if the locker dies the screen **stays locked**.
- Test on hardware from a spare TTY, and always have a hard-coded quit key.

## Done when
The user can log into it and work a full day.
