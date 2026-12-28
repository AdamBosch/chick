# chick-shot

Screenshots and region selection. Replaces: grim, slurp.

**Status:** usable (milestones 1 to 4 done)

## Goal
Capture an output, a window or a selected region.

## Protocols
`ext-image-copy-capture-v1`, `ext-image-capture-source-v1`, `ext-foreign-toplevel-list-v1`, `wlr-layer-shell-unstable-v1`

## Milestones
1. ~~Capture an output to PNG, on a file or stdout~~ (done)
2. ~~Region selection overlay, spanning outputs~~ (done)
3. ~~Window capture through `ext-foreign-toplevel-list-v1`~~ (done)
4. ~~`--copy`, handing the image to `chick-clip`~~ (done)

## Watch out for
- Handle mixed scales and rotated outputs.
- Freeze the screen by capturing before showing the overlay, so the overlay is never in the picture.
- Print the selected region with `--print-region`, for use in scripts.

## Done when
One command replaces `grim -g "$(slurp -d)" - | wl-copy` on the Print key.

## Using it
For the Print key, with `chick-shot` and `chick-clip` both in the `PATH`:

```bash
chick-shot --select --copy
```

A window chosen from a menu:

```bash
chick-shot --window "$(chick-shot --list-windows | chick-launch --dmenu --only-match)" window.png
```

- Without a file, or with `-`, the PNG goes to the standard output. With `--copy` and no file it is only copied. With both, it is saved and copied.
- What to capture: `--select`, `--geometry "X,Y WxH"`, `--output NAME` or `--window WINDOW`. Without any of these, all outputs in one picture. `--pointer` includes the mouse pointer.
- To select, drag with the left button, or click for a whole output. Escape and the right button cancel.
- `--print-region` prints the region as `X,Y WxH`, the format of `slurp`, which `--geometry` and `grim -g` read.
- It ends with 0 if it worked, 1 if the selection was cancelled, and 2 after an error. After a cancelled selection nothing is written, and `chick-clip` is not started.

## Decisions
- The code that captures is in `chick_ui::capture`, because `chick-portal` needs it too. It knows nothing of the command line or the overlay.
- Capturing has its own Wayland connection, and is finished before the overlay connects. `--select` cuts the region out of those pictures and does not capture again.
- `--print-region` captures nothing. It shows the live screen, shaded, and so also works without the capture protocols. It returns only after the compositor has removed the overlay, so that a script can capture straight away.
- A region has the highest scale of the outputs it touches. Pixels of those outputs are copied exactly, and the others are enlarged. Places without an output are transparent.
- Only one selection can be open. Another is refused, because it would capture the first one's overlay.
- Only shared memory is used, not GPU buffers. Colours with 10 bits are reduced to 8.
- The compositor has 5 seconds to send a picture. An output that is on the layout but sends nothing makes the whole capture fail.
- The PNG encoder is our own, in `chick_ui::capture`. Threads compress bands of rows, and the only repetitions it looks for are runs of zeros. It is about three times as fast as the `png` crate at its fastest setting, and the files are 5 to 15% smaller.
- There is no config file, because there is nothing to set. The overlay uses `theme.toml`.

## Testing
On 2026-12-26, seen in a headless mango with an output at scale 1 beside one at scale 1.5: all eight rotations give the same pixels as `grim`, as does a region at scale 1. A selection across both outputs (moved by a virtual pointer), the look of the overlay, cancelling with the right button, a click for a whole output, `--copy` with the real `chick-clip`, and capturing a kitty window also worked there. Both outputs together took under 0.1 s in a release build.

mango gives pictures of windows at scale 1 and without transparency, also on an output with a higher scale.

On 2026-12-28, with a fake compositor and an output of 3840x2160 on 4 cores, `--output` to a file took 69 ms, and 250 ms before the work was divided among threads. A part of the 69 ms is the fake compositor writing the picture. Not yet seen in a real compositor since that change.

`tests/shot.rs` runs the program against a fake compositor. Only tested there: Escape, `--pointer`, windows with transparency, sizes that change during a capture, and a compositor that does not answer.

Not tried: the live session with real monitors and a real mouse, the Print key, 10-bit outputs, and compositors other than mango.
