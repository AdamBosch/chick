#!/bin/sh
# Installs the programs in /usr/local, and adds "chick" to the sessions of the login
# manager. Build them first: cargo build --release --workspace
#
# It also installs the login screen chick-greet, with its PAM files in /etc/pam.d and a
# user of its own. It does not turn it on: crates/chick-greet/README.md says how.
#
#   sudo ./install.sh            install, or update after building again
#   sudo ./install.sh --remove   remove everything it installed
#
# DESTDIR puts it all in another folder, to look at it first.
set -eu
cd "$(dirname "$0")"
root="${DESTDIR:-}"
to="$root/usr/local"

programs="chick-wm chick-paper chick-sunset chick-idle chick-lock chick-notify
    chick-launch chick-bar chick-clip chick-shot chick-portal chickctl
    chick-greetd chick-greet chick-greet-session"

# Where a file comes from, and the folder it goes to.
files() {
    cat <<LIST
crates/chick-wm/session/chick.desktop share/wayland-sessions
crates/chick-wm/session/chick-session.target lib/systemd/user
crates/chick-portal/data/chick-portals.conf share/xdg-desktop-portal
crates/chick-portal/data/chick.portal share/xdg-desktop-portal/portals
crates/chick-portal/data/chick-portal.service lib/systemd/user
crates/chick-portal/data/org.freedesktop.impl.portal.desktop.chick.service share/dbus-1/services
crates/chick-greet/data/chick-greetd.service lib/systemd/system
LIST
}

# In crates/chick-greet/data, and where they go. These have another name there.
greet_files() {
    cat <<LIST
sysusers.conf $to/lib/sysusers.d/chick-greet.conf
tmpfiles.conf $to/lib/tmpfiles.d/chick-greet.conf
LIST
}

# These can have been changed by hand.
pam_files="chick-greet chick-greet-screen"

if [ -z "${DESTDIR:-}" ] && [ "$(id -u)" != 0 ]; then
    echo "This writes to /usr/local. Run it with sudo." >&2
    exit 1
fi

case "${1:-}" in
"")
    for program in $programs; do
        if [ ! -x "target/release/$program" ]; then
            echo "$program is not built. Run: cargo build --release --workspace" >&2
            exit 1
        fi
    done
    for program in $programs; do
        install -Dm755 -t "$to/bin" "target/release/$program"
    done
    files | while read -r file folder; do
        install -Dm644 -t "$to/$folder" "$file"
    done
    greet_files | while read -r file target; do
        install -Dm644 "crates/chick-greet/data/$file" "$target"
    done
    for name in $pam_files; do
        file="crates/chick-greet/data/pam.d/$name"
        target="$root/etc/pam.d/$name"
        if [ ! -e "$target" ]; then
            install -Dm644 "$file" "$target"
        elif ! cmp -s "$file" "$target"; then
            echo "Kept your $target, which differs from $file."
        fi
    done
    if [ -z "$root" ]; then
        systemd-sysusers "$to/lib/sysusers.d/chick-greet.conf"
        systemd-tmpfiles --create "$to/lib/tmpfiles.d/chick-greet.conf"
        systemctl daemon-reload
    fi
    echo "Installed. Log out, and choose \"chick\" on the login screen."
    echo "To use chick-greet as the login screen, see crates/chick-greet/README.md."
    ;;
--remove)
    # Without it, the computer would start without any login screen.
    used=$(readlink "$root/etc/systemd/system/display-manager.service" || true)
    if [ "${used##*/}" = chick-greetd.service ]; then
        echo "chick-greet is your login screen. Go back to SDDM first:" >&2
        echo "  sudo systemctl disable chick-greetd.service" >&2
        echo "  sudo systemctl enable sddm.service" >&2
        exit 1
    fi
    for program in $programs; do
        rm -f "$to/bin/$program"
    done
    files | while read -r file folder; do
        rm -f "$to/$folder/${file##*/}"
    done
    greet_files | while read -r file target; do
        rm -f "$target"
    done
    for name in $pam_files; do
        rm -f "$root/etc/pam.d/$name"
    done
    [ -n "$root" ] || systemctl daemon-reload
    echo "Removed. The user chick-greet and /var/lib/chick-greet are still there."
    ;;
*)
    echo "Usage: sudo ./install.sh [--remove]" >&2
    exit 2
    ;;
esac
