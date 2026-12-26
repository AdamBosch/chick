# chick-clip

Clipboard tools and history. Replaces: wl-clipboard, cliphist.

**Status:** usable (milestones 1 to 3 done)

## Goal
Copy and paste from the command line, with optional history.

## Protocols
`ext-data-control-v1`

## Milestones
1. ~~`chick-clip copy` and `chick-clip paste`, with MIME type selection~~ (done)
2. ~~Primary selection~~ (done)
3. ~~`chick-clip watch`: history daemon, with list, pick and delete commands (pairs with `chick-launch --dmenu`)~~ (done)

## Watch out for
- Clipboard contents belong to the process that copied them. `copy` must stay in the background until replaced.
- Never store entries offered with the `x-kde-passwordManagerHint` MIME type set to `secret`.
- History files must be readable only by the user, with a size limit.
- Pipes can block. Do not let a slow app hang the tool.

## Done when
It replaces `wl-copy` and `wl-paste` for text and images.

## Using it
```bash
echo hello | chick-clip copy
```

```bash
chick-clip paste > picture.png
```

- `copy` takes the standard input or text arguments, guesses the type (`--type` sets it), and returns once the contents can be pasted. `--trim-newline`, `--foreground` and `--clear` work as in `wl-copy`. `--sensitive` marks the contents as secret.
- `paste` prefers plain text, then PNG, then other images, then the rest. `--type` takes a MIME type, or a group such as `image` or `text`. `--list-types` shows what there is.
- `--primary` makes `copy`, `paste` and `pick` use the primary selection.
- For `chick-shot`: start `chick-clip copy --type image/png` and write the picture to its standard input. It ends with an error, and leaves the clipboard alone, if nothing is written.

Start `chick-clip watch` with the session to keep a history. Stop `wl-paste --watch cliphist store` first, if it is used. Then bind a key to:

```bash
chick-clip list | chick-launch --dmenu --only-match | chick-clip pick
```

With `delete` instead of `pick` it removes the entry. Both also take the number from `list`. `chick-clip delete --all` empties the history.

The config is `~/.config/chick/chick-clip.toml`, or the file given with `watch --config`. Restart `watch` after a change. These are the defaults:

```toml
entries = 500
entry_size = 10  # MiB, anything larger is not kept
total_size = 100 # MiB, the oldest entries go first
```

## Decisions
- `copy` starts itself again as a hidden command (`__serve`) to stay in the background, because `fork` needs `unsafe`. The contents go there as a file in memory, so they never touch a disk.
- It uses `smithay-client-toolkit` only for the matching versions of `wayland-client`, the protocols and `calloop`. `chick-ui` would bring in fonts and drawing.
- Contents with the `x-kde-passwordManagerHint` type are never recorded, whatever its value, and are not even asked for. Asking for the value could fail, and then a password might be kept.
- Slow programs: `copy` writes to each reader only when it is ready. Once replaced, it ends when all readers are done, or have read nothing for 10 to 20 seconds. `paste` gives up after 10 seconds without data (`--timeout`). `watch` ignores contents that stop arriving for 10 to 20 seconds, and records others meanwhile.
- Copying nothing is an error, unlike in `wl-copy`, so that a cancelled screenshot does not empty the clipboard.
- `paste` prints exactly what was copied. Only on a terminal does it add a missing line break after text. `wl-paste` always adds one, unless given `-n`.
- The history is in `~/.local/state/chick/chick-clip` (mode 0700), with a file (mode 0600) per entry. `list`, `pick` and `delete` use the files directly, so they work without `watch`. A lock on `last-id` keeps changes apart. That file also makes sure that no number is used twice, as a menu may still show a deleted entry.
- An entry has one type, the one `paste` would choose, and only text and images are kept. So formatted text is kept as plain text. Copying the same contents again moves the entry to the front.
- Only the clipboard is recorded, not the primary selection, which changes with every selected word.
- The first seat is used.
- Not covered: keeping the contents after the program that copied them ends, running a command on changes (`wl-paste --watch`), pasting only once (`wl-copy --paste-once`), and compositors that only have the older `wlr-data-control`.

## Testing
`tests/clipboard.rs` runs the program against a fake compositor. It covers text and images both ways, choosing types, the primary selection, being replaced, readers and writers that are slow or stuck, missing protocols, and the history with its limits, secrets, picking and deleting. One test takes 20 seconds, because it waits for the program to give up on a stuck reader.

On 2026-12-26, seen in a headless mango: text, a screenshot and the primary selection went both ways between this and `wl-copy` and `wl-paste`, 50 MB went through in under 0.1 s, `wl-paste` could read the secret hint, `watch` recorded and `pick` restored entries, and `chick-launch` showed the list. While idle, `watch` and `copy` did not wake up at all, and used about 5 MB of memory each (debug build). Both end with the compositor.

Not tried: the live session, real applications such as browsers, office programs and password managers, choosing an entry in the menu with a real keyboard, and a compositor other than mango.
