# chick-lock

Screen locker. Replaces: hyprlock, swaylock.

**Status:** not started

## Goal
Lock the session securely. **Security beats looks in every trade-off here.**

## Protocols and services
`ext-session-lock-v1`, and PAM for passwords

## Contract with chick-idle
`chick-lock --ready-fd N` writes a newline to file descriptor N after the compositor sends `locked`. It must not signal earlier.

## Milestones
1. Lock and draw a solid colour on every output, including ones plugged in while locked
2. Password entry through PAM on a separate thread, so the screen never freezes
3. Indicator for typing, checking, wrong password and Caps Lock
4. Clock and date, themed (current look: blurred screenshot, ring indicator, `%R` clock)
5. Optional: blurred screenshot background, captured before locking

## Watch out for
- Only call `unlock_and_destroy` after PAM succeeds. Any error or crash must leave the session locked.
- Clear password memory after use (`zeroize`), never log it, and do not derive `Debug` on its type.
- Do not use anything other than `ext-session-lock-v1`. A layer-shell overlay is not a lock.
- It needs `/etc/pam.d/chick-lock`. Keep the file in this crate and let the user install it.

## Testing safely
Test in a **nested compositor** first, never on the real session. For the first real-session test, have the user log in on another TTY beforehand, so they can recover if locking goes wrong.

## Done when
Killing it with `SIGKILL` leaves the screen locked, wrong passwords never unlock, and it has had a dedicated security review.
