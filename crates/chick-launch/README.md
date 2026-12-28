# chick-launch

Application launcher and menu. Replaces: fuzzel, wofi, rofi.

**Status:** usable (milestones 1 to 4 done), not yet tried on the live session

## Goal
Fuzzy-find and start applications, and act as a general picker for scripts.

## Protocols
`wlr-layer-shell-unstable-v1` with exclusive keyboard focus, and `xdg-activation-v1` if there is one

## Milestones
1. ~~`--dmenu` mode: lines in on stdin, choice out on stdout~~ (done)
2. ~~Application mode: read `.desktop` files, start the choice detached~~ (done)
3. ~~Fuzzy matching ranked by how often entries are used~~ (done)
4. ~~Icons~~ (done)

## Watch out for
- It must feel instant. Show the window first, then load icons.
- Follow the desktop entry spec for `Exec` field codes, `NoDisplay`, `OnlyShowIn` and `Terminal`. Do not pass `Exec` to a shell.
- Running it a second time should close it (currently done with `pkill fuzzel || fuzzel`).

## Done when
It replaces fuzzel on the user's `SUPER+D` binding.

## Using it
```bash
cargo install --path crates/chick-launch
```

In mango's config, no `pkill` is needed, because a second run closes the first:

```
bind=SUPER,d,spawn,chick-launch
```

As a menu for scripts. It ends with 1 if nothing was chosen, and with 2 after an error:

```bash
printf 'Lock\nLog out\n' | chick-launch --dmenu --lines 2 --prompt 'Session: '
```

- Up, Down, Tab, Ctrl+P/N or K/J, Page Up/Down and the wheel move. Enter or a click chooses. Escape, Ctrl+C or losing the focus closes it.
- Left, Right, Home, End, Ctrl+A/E, Ctrl+W, Ctrl+Backspace and Ctrl+U edit the input.
- In `--dmenu` mode, Enter prints what was typed if nothing fits, and Shift+Enter always does. `--only-match` turns this off, and `--index` prints the position instead of the line. A line can have an icon: `text\0icon\x1fname`, as in rofi and fuzzel.

The config is `~/.config/chick/chick-launch.toml`, or the file given with `--config`. These are the defaults:

```toml
width = 480              # logical pixels, as all sizes
lines = 10
prompt = "> "
icon_size = 24           # 0 to 64, 0 shows no icons
icon_theme = "Adwaita"
terminal = []            # such as ["kitty", "-e"], empty looks for one
```

Without `terminal`, it uses `xdg-terminal-exec`, then `$TERMINAL`, then the first well-known terminal that is installed.

## Decisions
- Ranking: entries are in three groups by how well they fit (`Kind::group` in `matching.rs`). Within a group, what is used more comes first, then the better fit. Generic name, keywords and program name count too, but only from the start of a word.
- A start counts half after 30 days, so that new habits win. The counts are in `~/.local/state/chick/chick-launch-history`. `--dmenu` remembers nothing.
- One launcher per Wayland display, through a lock on a file in the runtime directory. The kernel says who holds it, so there are no stale locks. The holder gets SIGTERM. This also holds between `--dmenu` and application mode.
- Starting an application first asks for an activation token, with the key or click that chose it, and passes it as `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID`.
- If an application cannot be started, the window stays open and says why.
- Applications get no standard input or output, and a process group of their own. They are not put in a systemd scope.
- `--dmenu` shows lines as they arrive, and prints them back byte for byte, also if they are not valid text.
- If nothing fits when Enter is pressed and more lines may follow, the Enter is kept until the input ends, and then chooses. Any other action before that takes it back. Dropping it would lose the Enter of someone who types faster than the script.
- The matching is our own, about 200 lines, to rank and highlight as described here.
- With very many lines, only what can be seen is put in order (`Menu::rank`), and typing on only looks at what was found before (`Pattern::narrows`). So whatever fits a longer input must also fit its start.
- Texts of the last frame are kept for the next one (`Texts` in `view.rs`), because layout takes longer than drawing.
- Not covered: actions of desktop entries (such as "New private window"), entries that can only be started over D-Bus, pasting, and starting typed commands.

## Testing
`tests/launcher.rs` runs the program against a fake compositor that types and clicks. It covers choosing, cancelling, typed text, slow input, Enter before the end of the input, starting applications with and without a token, their order after use, a program that is missing, a second run, losing the focus, and missing protocols.

On 2026-12-26, seen in a headless mango with a virtual keyboard and pointer, and the user's 47 installed applications: icons (PNG, SVG and symbolic), highlighting, scales 1 and 1.5, clicks and the wheel, an entry with `Terminal=true` through a stand-in for the terminal, and activation tokens from mango. The first frame was ready about 30 ms after the start, and all icons after about 110 ms (release build). While idle it used no CPU, and about 14 MB of memory. 200,000 lines took 0.13 s of CPU time.

On 2026-12-28, in a headless sway with a virtual keyboard: opening with 200,000 lines took 29 ms of CPU time and 38 MB (127 ms and 62 MB before), and each key about 20 ms (55 ms before). With 160 applications, each key took about 1.1 ms, nearly all of it for drawing.

Not tried: the live session, a real keyboard, real applications taking the focus with the token, and a compositor other than mango.
