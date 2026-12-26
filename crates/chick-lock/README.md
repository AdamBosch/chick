# chick-lock

Screen locker. Replaces: hyprlock, swaylock.

**Status:** usable (milestones 1 to 4 done). On 2026-12-26 the user locked and unlocked the real `chick-wm` session with it. A real suspend is not tried

## Goal
Lock the session securely. **Security beats looks in every trade-off here.**

## Protocols and services
`ext-session-lock-v1`, and PAM for passwords

## Contract with chick-idle
`chick-lock --ready-fd N` writes a newline to file descriptor N after the compositor sends `locked`. It must not signal earlier.

## Milestones
1. ~~Lock and draw a solid colour on every output, including ones plugged in while locked~~ (done)
2. ~~Password entry through PAM on a separate thread, so the screen never freezes~~ (done)
3. ~~Indicator for typing, checking, wrong password and Caps Lock~~ (done)
4. ~~Clock and date, themed (current look: blurred screenshot, ring indicator, `%R` clock)~~ (done)
5. Optional: blurred screenshot background, captured before locking (not built)

## Watch out for
- Only call `unlock_and_destroy` after PAM succeeds. Any error or crash must leave the session locked.
- Clear password memory after use (`zeroize`), never log it, and do not derive `Debug` on its type.
- Do not use anything other than `ext-session-lock-v1`. A layer-shell overlay is not a lock.
- It needs `/etc/pam.d/chick-lock`. Keep the file in this crate and let the user install it.

## Testing safely
Test in a **nested compositor** first, never on the real session. For the first real-session test, have the user log in on another TTY beforehand, so they can recover if locking goes wrong.

## Done when
Killing it with `SIGKILL` leaves the screen locked, wrong passwords never unlock, and it has had a dedicated security review.

## Setting it up
PAM needs to know the program. From the root of this repository:

```bash
sudo install -m 644 crates/chick-lock/pam.d/chick-lock /etc/pam.d/chick-lock
```

Without this file it refuses to lock, because PAM would then reject every password. It uses the same rules as a login, so repeated wrong passwords can lock the account for a while (`pam_faillock`).

If the locker itself dies, the session stays locked. Log in on another TTY and start it again there, with `WAYLAND_DISPLAY` set to the locked session's. This works on compositors that let a new locker take over, such as mango.

## Config
`~/.config/chick/chick-lock.toml`. Every key is optional. These are the defaults:

```toml
time = "%H:%M"         # strftime, updated every minute, "" hides it
date = "%a, %-d %b"
allow_empty_password = false # for accounts without a password
# color = "#1e2027"    # the theme's background if not set
```

Colours and font come from `theme.toml`: `accent` for typing and checking, `urgent` for deleting and wrong passwords. A mistake in either file is logged, and the defaults are used, because the screen must lock anyway.

Escape, Ctrl+U and Ctrl+Backspace clear what was typed. When nothing is left, also after deleting one by one, it says "Cleared". A half-typed password is forgotten after 30 seconds.

## Decisions
- `chick_common::pam` calls libpam directly, and `chick-greet` uses it too. The bindings on crates.io either need `bindgen`, or keep copies of the password that they do not clear.
- Only `PAM_SUCCESS` from `pam_authenticate` becomes `Verdict::Accepted`, and only that unlocks. If the check crashes, that counts as a rejection.
- Account rules (`pam_acct_mgmt`) are not checked: an expired account must still be able to unlock its own session.
- Only hidden prompts get the password. Any other question fails the check. Messages from PAM are shown only after a failed check, so a fingerprint reader would not ask for the finger (not tried).
- The password has a fixed place in memory, is cleared after use, and is handed to PAM as a copy that PAM clears. The process is not dumpable: no core dumps, and other programs of the user cannot read its memory. It is not kept out of swap, so encrypt swap.
- Enter does nothing while the password is empty or Enter is held down, so that neither uses up attempts.
- The mark on the ring moves for each key, but does not tell how many characters there are. Only an empty password is told ("Cleared"), so that nobody has to guess whether they deleted enough.

## Tested
After these tests, the PAM and password code moved to `chick-common` for `chick-greet`. Since then, the user locked and unlocked the real `chick-wm` session, with `chick-idle` running and the shipped PAM file, and reported that it works.

On 2026-12-26 in a headless mango, with a stand-in for `/etc/pam.d` (through `bwrap`) that accepted one test password:
- Wrong passwords did not unlock, the right one did. After `SIGKILL` the screen stayed covered, and a new locker could take over.
- Outputs plugged in while locked were covered. With all outputs unplugged and one plugged in again, it still unlocked.
- The newline on `--ready-fd` arrived. A second locker was refused and wrote an error.
- No CPU use in 3 seconds. A typed password was gone from memory after the check.

Also seen in a nested `chick-wm`: the lock screen, the newline on `--ready-fd`, and that the screen stays locked after `SIGKILL`.

Not tried: a real suspend, unplugging a monitor on the real session, and compositors other than mango and `chick-wm`.

## Security review
On 2026-12-26 the chat that wrote this re-read the whole change, including the lock code in `chick-ui`. It found no way past the lock, but three ways to be shut out, all fixed:
- With nobody reading its log any more, the next log message ended the locker.
- An absurd font size in `theme.toml` froze or ended it after locking. Font sizes are now limited (40 here), and a panic while drawing no longer ends it.
- After a frame that could not be drawn, `chick-ui` could commit the old one at the new size, which is a protocol error. `chick-ui/tests/session_lock.rs` checks this, and that unlocking before `locked` does nothing.

Known limits:
- A PAM module that never answers leaves it at "Checking…", and no other attempt is possible.
- Any program of the same user can kill the locker. The screen stays locked, but on compositors that let a new locker take over, that program could then lock and unlock by itself. This protects against people at the keyboard, not against malware.

It was not an independent review. One by somebody else is still a good idea.
