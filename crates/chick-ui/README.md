# chick-ui

Wayland client toolkit: surfaces, input and drawing.

**Status:** usable (milestones 1 to 5 done)

## Goal
The common base for everything that draws on screen: bar, wallpaper, lock, launcher, notifications, screenshot selection.

## Scope
- Connection, registry, outputs (including hotplug), seats, keyboard and pointer
- Layer-shell surfaces, and session-lock surfaces for `chick-lock`
- Shared-memory buffers, integer and fractional scaling
- Drawing: filled and rounded rectangles, borders, images, shaped text
- A `calloop` event loop that programs can add their own timers and sockets to

Keep it a thin toolkit. Do not build a general widget framework: add a widget only when a second program needs it.

The capture code is here too, behind a feature, because `chick-shot` and `chick-portal` share it.

## Suggested crates
`smithay-client-toolkit`, `calloop`, `tiny-skia`, `cosmic-text`

## Protocols
`wlr-layer-shell-unstable-v1`, `ext-session-lock-v1`, `wp-fractional-scale-v1`, `wp-viewporter`, `wp-cursor-shape-v1`, and for `capture` also `ext-image-copy-capture-v1`, `ext-image-capture-source-v1` and `ext-foreign-toplevel-list-v1`

## Milestones
1. ~~A solid-colour layer surface on every output, surviving hotplug~~ (done, `examples/solid.rs`)
2. ~~Correct scaling~~ (done)
3. ~~Shapes, images and text~~ (done, `examples/gallery.rs`)
4. ~~Pointer and keyboard events, including key repeat and layout switching~~ (done, `examples/input.rs`)
5. ~~Session-lock surfaces~~ (done, used by `chick-lock`)

## Done when
The examples look sharp on both monitors, and idle programs use no CPU: redraw only when something changed.

## Using it
Start with the example at the top of `src/lib.rs`: implement `App`, pass a function that creates it to `run`, and ask for things through `Ui`. The same page shows how to add timers and sockets, and how to use protocols this crate does not cover.

```bash
cargo run -p chick-ui --example gallery
```

- Sizes and positions are logical pixels everywhere. Only resize images to physical pixels (`canvas.scale()`), because drawing a large image scaled down is slow and rough.
- `App::draw` gets an empty canvas and draws everything. Call `ui.redraw(id)` when something changed. For animations, call `canvas.request_frame()` while drawing.
- `Fonts::new` reads all installed fonts, so create it once. Keep `Text` while it stays the same.
- `Fonts::layout_spans` lays out text that is partly bold, italic, underlined or in another colour.
- `ui.last_press()` and `ui.last_key_press()` have the seat and serial of the last click and key, for protocols such as `xdg-activation-v1`.
- `markup` cleans text from other programs and reads its simple HTML-like markup into spans.
- `icon` finds and decodes icons by name (icon themes) or path. Turn on the feature `icons` for it. It reads files, so use it on a thread. `Loader::named_in` also looks in a directory that a program brings along.
- `resize` stretches pictures quickly, on several threads if they are large.
- `capture` takes pictures of outputs and windows, and puts them together. Turn on the feature `capture` for it. It has its own Wayland connection and waits for the compositor, so use it before `run` or on a thread.
- Import `calloop`, `client` and `protocols` from `chick_ui`, so that the versions match.
- `KeyboardEvent` has no `Debug`, to keep passwords out of logs. The toolkit clears its own copy of the text. Programs that take passwords must clear `Key::text` themselves.
- `click_through` is fixed when the surface is created. Of the other options, only the size can change later (`ui.resize`). Add more when a program needs them.

## Decisions
- Session lock: `ui.lock_session()`, then `ui.lock_surface(output)` for every output, then `App::locked`. Only `ui.unlock_session()` unlocks, and it ends the program. If a lock surface cannot be drawn, that is logged and does not end the program, because then nothing could unlock.
- Layer-shell is required once a program asks for a surface: `run` then returns `Error::Unsupported`. Without fractional scaling, whole scales are used. Without cursor-shape, the cursor theme is used.
- Every frame is drawn in full. There is no damage tracking.
- Icon themes are remembered for five seconds (`REMEMBER`), so a launcher does not search the disk for each icon, and a daemon still notices new ones.
- Release builds use `opt-level = "s"`, and 3 only for the crates listed in the root `Cargo.toml`. The level of the program itself also counts for the code it uses, so measure in a whole program.
- Icons are behind a feature, because `resvg` and `image` bring in many crates. Decoding other image files is left to the programs.
- Key repeat is our own. `smithay-client-toolkit` 0.21.1 panics if a keyboard is unplugged while its repeat timer is pending.
- `cosmic-text` 0.19 leaves a space at the start of a shortened last line. `text.rs` hides it.
- Not covered: touch, popups, and clipboard.

## Testing
On 2026-12-26, seen on mango: the gallery on both real monitors, at scale 1. Seen only in a headless mango: scales 1.5 and 2, hotplug, keyboard and pointer (sent by virtual devices). Not tried: a compositor other than mango, and the fallbacks for missing protocols.

A headless mango is a safe way to test. Give it its own `XDG_RUNTIME_DIR` and config file, and unset `WAYLAND_DISPLAY`, `DISPLAY` and `MANGO_INSTANCE_SIGNATURE`:

```bash
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 mango -c test.conf
```

`mmsg dispatch create_virtual_output` and `destroy_all_virtual_output` plug outputs in and out. Set `MANGO_INSTANCE_SIGNATURE` to the test instance's socket first, or they act on the live session.
