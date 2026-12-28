# chick-paper

Wallpaper daemon. Replaces: hyprpaper, swaybg.

**Status:** usable (milestones 1 to 3 done, cycling and fading not built)

## Goal
Show a wallpaper on every output. This is the first program to build because it proves `chick-ui` works.

## Protocols
`wlr-layer-shell-unstable-v1` (background layer)

## Milestones
1. ~~One image on all outputs, with fill, fit, centre and tile modes~~ (done)
2. ~~Per-output images, hotplug and correct scaling~~ (done)
3. ~~Change wallpaper at runtime~~ (done, `SIGHUP` reload)
4. Optional: cycling on a timer, and a fade between images

## Watch out for
- Decode and scale once per output size, then drop the full-size image from memory.
- Set an empty input region so clicks go through.

## Done when
It stays up through unplugging a monitor, and uses no CPU when idle.

## Using it
```bash
cargo run --release -p chick-paper
```

Without a config file it shows the theme's background colour. The config is `~/.config/chick/chick-paper.toml`, or the file given with `--config`. Every key is optional:

```toml
image = "~/Backgrounds/forest.jpg" # JPEG, PNG or WebP
mode = "fill"                      # fill, fit, centre or tile
color = "#1e2027"                  # behind the image, default from theme.toml

[outputs.HDMI-A-1] # keys not set here come from the top
image = "~/Backgrounds/city.png"
mode = "fit"
```

- Relative paths start at the config file's directory. `image = ""` turns the image off for one output.
- `centre` and `tile` do not resize: one image pixel is one physical pixel, at any scale.
- After changing the config or an image, reload with `pkill -HUP chick-paper`. If the config has a mistake, the old wallpaper stays and the error is logged. If an image cannot be loaded, its output shows the colour.

## Decisions
- `SIGHUP` instead of a socket: the config file stays the only place that says what is shown, so a change also survives a restart.
- Images are loaded while drawing, not on a thread. A 4K photo takes about 0.05 seconds in a release build, nothing else needs an answer meanwhile, and there is no flash of an empty background.
- The resized images are kept while an output shows them, so outputs of the same size share one. Outputs of different sizes each decode the file.
- Only JPEG, PNG and WebP are enabled in the `image` crate, which is used only to decode.
- Resizing is our own, in `resize.rs`: the same Lanczos filter as in `image`, with whole numbers and up to 4 threads. A 4K picture takes 15 ms for a 1080p output, instead of 270 ms, and differs by at most one step of 255 on screen. The compiler only makes vector instructions of it at `opt-level = 3`. With "s", it takes about three times as long.
- Rotated photos are resized first and turned afterwards, when there are fewer pixels.

## Testing
On 2026-12-26, seen in a headless mango (see the `chick-ui` README): all modes, per-output images, reload with good and bad configs, a rotated photo, and unplugging outputs, including all of them. A screenshot matched the image exactly at scales 1, 1.25, 1.5 and 2. At 1.1 mango rounds the surface size down, so the image is one pixel row short and gets stretched slightly. Idle for 10 seconds, it did not wake up once.

Also run on the live mango session with both real monitors at scale 1: each showed its own image in the gaps between windows, a reload worked, and it did not wake up while idle. It was drawn over a running `awww-daemon`, so stop other wallpaper programs first.

On 2026-12-28, in a headless sway 1.9 at 1920x1080 on 4 cores: from the start to the first frame, a 4K JPEG took 62 ms (342 ms before the own resizing and other changes), a PNG 115 ms (387 ms) and a WebP 255 ms (524 ms). Nearly all that is left is decoding. Screenshots of fill, fit, centre and tile, also with a rotated photo, were the same as before within one step of 255.

Not tried: unplugging a real monitor, clicks going through, and a compositor other than mango.
