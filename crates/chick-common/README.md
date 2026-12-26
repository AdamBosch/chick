# chick-common

Shared config loading, theme, paths and logging.

**Status:** not started

## Goal
The small things every program needs, so that they all behave alike.

## Scope
- `config`: load `$XDG_CONFIG_HOME/chick/<program>.toml` into a serde struct. A missing file means defaults. A bad file gives an error with file, line and key.
- `theme`: load `theme.toml` (colours, font, radius, border) with built-in defaults. Programs take their look from here.
- `paths`: config, state, cache and runtime directories.
- `logging`: one `init()` using `tracing`, with its level set by `CHICK_LOG`.

Not here: Wayland, drawing, D-Bus.

## Suggested crates
`serde`, `toml`, `tracing`, `tracing-subscriber`, `thiserror`

## Milestones
1. Paths and logging
2. Config loading, with tests for missing, partial and invalid files
3. Theme, with hex colour parsing
4. Optional: watch files for live reload

## Done when
A program can load its config and theme in a few lines, and the tests cover the error cases.
