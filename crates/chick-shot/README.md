# chick-shot

Screenshots and region selection. Replaces: grim, slurp.

**Status:** not started

## Goal
Capture an output, a window or a selected region.

## Protocols
`ext-image-copy-capture-v1`, `ext-image-capture-source-v1`, `wlr-layer-shell-unstable-v1`

## Milestones
1. Capture an output to PNG, on a file or stdout
2. Region selection overlay, spanning outputs
3. Window capture through `ext-foreign-toplevel-list-v1`
4. `--copy`, handing the image to `chick-clip`

## Watch out for
- Handle mixed scales and rotated outputs.
- Freeze the screen by capturing before showing the overlay, so the overlay is never in the picture.
- Print the selected region with `--print-region`, for use in scripts.

## Done when
One command replaces `grim -g "$(slurp -d)" - | wl-copy` on the Print key.
