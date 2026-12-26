# chick

A self-made Wayland desktop in Rust. One Cargo workspace, built one package per chat.

## Before you start
1. Read `crates/<package>/README.md`. It is the spec for that package.
2. Read the README and public API of any shared crate it uses.
3. Work only on the package and milestones the user named.

## Dependency policy
The goal is to own the **programs**, not to rewrite every library.
- Allowed: established libraries for Wayland, GPU, input, fonts, images, D-Bus, PAM and PipeWire. Smithay is fine.
- Not allowed: running or wrapping the tools being replaced (waybar, swaylock, grim, wl-copy and so on), wlroots, GTK, Qt.
- Every new crate needs a reason. Prefer a few lines of code over a small dependency.
- Declare versions in the root `[workspace.dependencies]`. Look up the current version and its docs instead of relying on memory, especially for `smithay` and `smithay-client-toolkit`.

## Architecture rules
- Programs are separate processes, and never depend on each other's crates. They meet through Wayland protocols, D-Bus, command-line flags or `chick-ipc`.
- Use a standard Wayland protocol when one exists. Use `chick-ipc` only for what they cannot do.
- Every program except `chickctl` must also run on other compositors. If a protocol is missing, exit with a clear message or turn off that feature.
- Shared code goes in `chick-common`, `chick-ui` or `chick-ipc`, but only once two programs need it. Keep changes there small and backwards compatible, because other chats rely on them.
- Event loop: `calloop`. Do not add tokio. Use `zbus` without it.
- Config is TOML in `~/.config/chick/<program>.toml`, with colours and fonts in `theme.toml`. Everything must work with no config file.
- No busy polling. An idle program uses no CPU.

## Code rules
- `unsafe` is denied across the workspace. If it cannot be avoided, allow it on the smallest item with a `// SAFETY:` comment.
- No `unwrap` or `expect` on anything from outside the program (files, clients, D-Bus, the compositor).
- Keep logic (layout, parsing, matching, schedules) apart from Wayland code, and unit test it.
- Other projects may be read to learn behaviour. Do not copy their code without checking the licence with the user.

## Testing
- Before finishing, run `cargo fmt`, `cargo clippy --workspace --all-targets` and `cargo test --workspace`.
- The user's live session is mango (wlroots 0.20) on an AMD laptop, with `eDP-1` and sometimes `HDMI-A-1`. On 2026-12-26 it offered every Wayland protocol the client programs here need.
- Never stop, replace or reconfigure the user's running programs (mango, waybar, mako and so on), or edit their dotfiles or `/etc`, unless asked.
- Test `chick-lock` and `chick-wm` nested inside a window, not on the live session.
- Say plainly what was only compiled and what was seen working.

## Before you finish
Update the **Status** line and finished milestones in the package README, and its status in the root `README.md`. Record there any decision a later chat needs.
