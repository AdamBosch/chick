# chick-greet

Login screen. Replaces: SDDM.

**Status:** usable. It is the login screen of the real machine since 2026-12-26. Mango and KWallet are not confirmed yet: see [Tested](#tested)

## Goal
Log in from the boot screen, choose which desktop to start, and come back here after logging out. **It is the first program here that runs as root, so security beats looks and features in every trade-off.**

## Parts
Each does as little as possible with the rights it has:

| Program | Runs as | What it does |
| --- | --- | --- |
| `chick-greetd` | root | Starts the login screen, passes logins on, remembers the last one, shuts down and restarts |
| `chick-greetd --worker` | root | One for each login: PAM, the logind session, and starting one program as the user |
| `chick-greet` | `chick-greet` | The login screen, in a `chick-wm --kiosk` |
| `chick-greet-session` | the user | Loads the environment of the login shell, reads the session file and starts the desktop |

## Protocols and services
`wlr-layer-shell-unstable-v1` for the login screen, PAM, and logind through `pam_systemd`. The programs talk over Unix sockets with the messages in `src/message.rs`.

## Milestones
1. ~~Messages, session files and the remembered login, with tests~~ (done)
2. ~~Daemon and worker: PAM, dropping root, waiting for the end of the session~~ (done)
3. ~~Login screen: name, password, session, shut down and restart, on every output~~ (done)
4. ~~`chick-greet-session`: the environment of the login shell~~ (done)
5. ~~Files to install, and the way back to SDDM~~ (done)

## Watch out for
- A worker for each login is needed: `pam_systemd` moves the calling process into the new session, and other modules change it for good.
- The unit must not use `NoNewPrivileges`, `ProtectSystem`, `PrivateTmp` and the like. The desktop would inherit them, and `sudo` would stop working.
- `pam_kwallet5` keeps the password between the login and opening the session, so both need the same PAM handle. It only acts if `XDG_SESSION_TYPE` is set in PAM.
- `chick-wm` has built-in keys that open a terminal. Only `--kiosk` turns them off.
- `loginctl terminate-session` also kills the worker. That is a normal end of a session, not a failure.
- After an update, an old daemon can meet a new login screen. Increase `VERSION` in `message.rs` with every change to a message. The daemon then ends, and systemd starts the new one.

## Done when
The user logs in to both chick and mango with it, KWallet is unlocked, and going back to SDDM has been tried once.

## Using it
| Keys | Action |
| --- | --- |
| `Up`, `Down` | Another desktop, from anywhere |
| `Tab`, `Shift+Tab` | The next field or button |
| `Return` | Log in, or press the button |
| `Escape` | Clear the password |
| `ctrl+alt+F2` to `F6` | A text terminal |

The mouse works too. The last user and desktop are filled in. The first time, that is the user if there is only one. A password that was typed and left there is forgotten after 30 seconds.

What the desktop writes goes to `~/.local/state/chick/session.log`, and that of the login before to `session.log.old`. What the login screen writes is in `journalctl -b -u chick-greetd`.

As with SDDM, three wrong passwords lock the account for ten minutes (`pam_faillock`). Root can end that with `faillock --user NAME --reset`.

### Settings
The login screen cannot read files in a home folder, so its settings are in `/etc/chick`. All are optional, and a file with a mistake counts as missing:
- `/etc/chick/theme.toml`: colours and font, the same file as `~/.config/chick/theme.toml`
- `/etc/chick/chick-wm.toml`: keyboard layouts, monitors, mouse. A copy of the one in the home folder works, because its key bindings and `autostart` do nothing here.

## Trying it, and the way back
SDDM stays installed. Do these in order, and stop at the first one that does not work.

**1. Build and install.** This changes nothing about how the computer starts:

```bash
cargo build --release --workspace
```
```bash
sudo ./install.sh
```

The keyboard layouts and monitors of the desktop, for the login screen too:

```bash
sudo install -Dm644 ~/.config/chick/chick-wm.toml /etc/chick/chick-wm.toml
```

**2. Look at it on terminal 8**, while the desktop and SDDM keep running. Save your work first. The screen switches there by itself:

```bash
sudo systemd-run --collect --unit=chick-greet-try -p RuntimeDirectory=chick-greet -p StateDirectory=chick-greet /usr/local/bin/chick-greetd --terminal 8
```

Look at both monitors, move the pointer, switch the keyboard layout, and type one wrong password. The buttons for shutting down and restarting are real here too. Do not log in: a second desktop of the same user would disturb the first one. `ctrl+alt+F1` goes back. Then stop it:

```bash
sudo systemctl stop chick-greet-try
```

If the screen stays black and the keys do nothing, hold the power button. The computer still starts with SDDM.

**3. Make sure that a text login works:** `ctrl+alt+F3`, log in, `exit`, `ctrl+alt+F1`. It is the way back if anything goes wrong.

**4. Switch**, and then restart the computer:

```bash
sudo systemctl disable sddm.service
```
```bash
sudo systemctl enable chick-greetd.service
```

**5. Check:** log in to both desktops, log out of both, and look whether KWallet opens without asking. `sudo` has to work in both.

### Going back to SDDM
From the desktop or from a text terminal, and then restart:

```bash
sudo systemctl disable chick-greetd.service
```
```bash
sudo systemctl enable sddm.service
```

### If there is no login screen
- If it ends five times in a row, it gives up, and a text login appears on the first terminal.
- Otherwise press `ctrl+alt+F2` for one.
- If the keyboard does nothing: restart, press `e` in the boot menu (systemd-boot, it shows for 3 seconds), add a space and `systemd.unit=multi-user.target` to the end of the line, and press Return. This starts without any login screen, once, with a text login.

Log in there, go back to SDDM as above, and `sudo reboot`. `journalctl -b -1 -u chick-greetd` then tells what happened.

`sudo ./install.sh --remove` refuses to work while chick-greet is the login screen.

## Decisions
- The daemon never reads a session file. The login screen sends the ID of one, which can only have letters, digits and `-_.+`. The file is first read by `chick-greet-session`, which has the rights of the user already. So a bad file can do no more than the user can.
- The messages are packets (`SOCK_SEQPACKET`), so there is never half a message to deal with. Everything in them is checked: lengths, UTF-8, and no control characters. A zero in a password would hide the rest from PAM.
- The socket belongs to the user `chick-greet`, in a folder where only root can write, and the daemon also checks who connects. It only exists while the login screen is shown.
- Only PAM decides who may log in, by the rules of SDDM: `system-login` of Arch. There is no automatic login. An account that has an empty password can log in without one, as on a text terminal. Users below 1000 are refused, so root cannot start a desktop.
- After `setresuid`, the worker tries to become root again, and starts nothing if that works.
- The daemon, the workers and the login screen clear passwords after use, leave no core dumps, and other users' programs cannot read their memory. As with `chick-lock`, they are not kept out of swap.
- A refused login is logged without the name, because people type passwords into the wrong field.
- The session of the login screen ends before the one of the user starts, because both use the same terminal.
- If the worker dies, the desktop is told to end, and if the daemon dies, the worker ends the desktop. Otherwise a new login screen would start on top of it.
- The daemon shuts down and restarts with `systemctl`, so anybody at the keyboard can, also while somebody is logged in on another terminal. SDDM does the same, and there is a power button anyway.
- It shows how long the password is, unlike `chick-lock`. That helps to notice keys that did not arrive.
- The environment comes from `/etc/profile`, `~/.profile` and the login shell, like with SDDM. For fish, the first two are read by `sh`. For shells other than fish, bash and zsh, only those two are read.
- If another terminal is shown when a session ends, the login screen waits until its own is shown again.
- It writes to `/etc/pam.d` because PAM only looks there. `install.sh` keeps a file there that was changed by hand.
- `calloop` is only used in the login screen. The daemon waits with one call to `poll`, which is less code to trust.

## Testing
The login screen in a window, with a stand-in for the daemon. The password is `chick`:

```bash
cargo build -p chick-greet --bins --examples
```
```bash
cargo run -p chick-wm -- --kiosk target/debug/examples/fake-daemon
```

The daemon needs root, but not the real one: `unshare --user --map-auto --map-root-user --mount --pid --fork` gives several users to test with. In there, before anything else, put `/dev/null` over `/dev/tty1` with a bind mount, because the terminal belongs to the live session, and an empty `/run` over the real one, because of logind. Then lay an own `passwd`, `shadow` and `pam.d` over `/etc`, a stand-in over `systemctl`, and a script in the place of `chick-wm` that starts the real one in a window of a headless compositor.

### Tested
On 2026-12-26, in this way, with the shipped `chick-greet` file for PAM and a test user with fish:
- Wrong passwords and a system user were refused, the right password started the chosen session.
- The session had the user, groups, folder and environment it should have, no capabilities, and could not become root. `pam_kwallet5` prepared its socket.
- The login screen ran as its own user, came back after a session ended, crashed or was killed, and showed why a session crashed. It remembered the last user and session.
- A session that ignores SIGTERM was killed after 5 seconds. A login screen that never works made the daemon give up after 8 seconds, with exit code 3.
- Connections from another user and from root were refused, and another version of the messages ended the daemon.
- After a check, the password was in the memory of no process. Nothing used the CPU while waiting.
- On two outputs, with the mouse, with Caps Lock and with a second keyboard layout. No key opened a terminal.

Later that day on the real machine: `install.sh`, starting at boot instead of SDDM, logging in to chick three times and logging out twice. At boot the first login screen ended at once, because `amdgpu` was still loading. The second one, 2 seconds later, worked.

Not confirmed:
- That KWallet is really unlocked. Its PAM module ran.
- Starting mango from it
- Going back to SDDM

## Security review
On 2026-12-26 the chat that wrote this re-read the parts that run as root. It is not an independent review, and one by somebody else is still a good idea.

Known limits:
- The compositor of the login screen sees every key, like any compositor. It is not protected against core dumps, which only root can read.
- A PAM module that never answers leaves the login screen at "Checking…". The buttons and the text terminals still work.
- Somebody who takes over the login screen, for example through a mistake in the compositor, sees the passwords typed there. They cannot log in without one.
