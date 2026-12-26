#!/bin/sh
# Installs the programs in /usr/local, and adds "chick" to the sessions of the login
# manager. Build them first: cargo build --release --workspace
#
#   sudo ./install.sh            install, or update after building again
#   sudo ./install.sh --remove   remove everything it installed
#
# DESTDIR puts it all in another folder, to look at it first.
set -eu
cd "$(dirname "$0")"
to="${DESTDIR:-}/usr/local"

programs="chick-wm chick-paper chick-sunset chick-idle chick-lock chick-notify
    chick-launch chick-bar chick-clip chick-shot chick-portal chickctl"

# Where a file comes from, and the folder it goes to.
files() {
    cat <<LIST
crates/chick-wm/session/chick.desktop share/wayland-sessions
crates/chick-wm/session/chick-session.target lib/systemd/user
crates/chick-portal/data/chick-portals.conf share/xdg-desktop-portal
crates/chick-portal/data/chick.portal share/xdg-desktop-portal/portals
crates/chick-portal/data/chick-portal.service lib/systemd/user
crates/chick-portal/data/org.freedesktop.impl.portal.desktop.chick.service share/dbus-1/services
LIST
}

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
    echo "Installed. Log out, and choose \"chick\" on the login screen."
    ;;
--remove)
    for program in $programs; do
        rm -f "$to/bin/$program"
    done
    files | while read -r file folder; do
        rm -f "$to/$folder/${file##*/}"
    done
    echo "Removed."
    ;;
*)
    echo "Usage: sudo ./install.sh [--remove]" >&2
    exit 2
    ;;
esac
