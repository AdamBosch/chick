# chick-common

Shared config loading, theme, paths and logging.

**Status:** usable (milestones 1 to 3 done, live reload not built)

## Goal
The small things every program needs, so that they all behave alike.

## Scope
- `config`: load `$XDG_CONFIG_HOME/chick/<program>.toml` into a serde struct. A missing file means defaults. A bad file gives an error with file, line and key.
- `theme`: load `theme.toml` (colours, font, radius, border) with built-in defaults. Programs take their look from here.
- `paths`: config, state, cache and runtime directories, and where programs install shared data.
- `timer`: `WallTimer`, which follows the wall clock, also after a suspend and when the clock is changed. For clocks and schedules.
- `desktop`: reads desktop entry files and their commands. For `chick-launch` and the session files of `chick-greet`.
- `password`, `pam` and `account`, behind the feature `login`: memory that is cleared, logging in, and the user database. For `chick-lock` and `chick-greet`. All `unsafe` code of this crate is there.
- `logging`: one `init()` using `tracing`, with its level set by `CHICK_LOG`.

Not here: Wayland, drawing, D-Bus.

## Suggested crates
`serde`, `toml`, `tracing`, `tracing-subscriber`, `thiserror`

## Milestones
1. ~~Paths and logging~~ (done)
2. ~~Config loading, with tests for missing, partial and invalid files~~ (done)
3. ~~Theme, with hex colour parsing~~ (done)
4. Optional: watch files for live reload

## Done when
A program can load its config and theme in a few lines, and the tests cover the error cases.

## Using it
See the example at the top of `src/lib.rs`, and run `cargo run -p chick-common --example show-theme`.

- The config file has the full program name: `config::load("chick-bar")` reads `~/.config/chick/chick-bar.toml`.
- Put `#[serde(default, deny_unknown_fields)]` on every config struct. Without `default`, partial files fail. Without `deny_unknown_fields`, typing mistakes go unnoticed.
- `load_file` is for a `--config` flag. It also treats a missing file as defaults.
- The path functions do not create directories. Create state and history directories with mode 0700.
- `CHICK_LOG` takes a single level, not per-module filters. Logs go to stderr, so stdout stays free for output.

## Theme file
Every key is optional. These are the defaults:

```toml
[colors] # "#rrggbb" or "#rrggbbaa"
background = "#1e2027"
surface = "#383c4a"
text = "#ffffff"
muted = "#9aa0ad"
accent = "#90b1b1"
urgent = "#eb4d4b"
border = "#7c818c"

[font]
family = "JetBrainsMono Nerd Font"
size = 14 # logical pixels

[border] # logical pixels
width = 1
radius = 10
```

## Decisions
- `serde_path_to_error` is used because `toml` alone reports the line but not the full key.
- Live reload waits until a program needs it, since it has to fit that program's event loop.
