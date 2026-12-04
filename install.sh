#!/usr/bin/env bash
# Install (or update) rM Drive, formerly RMfuse.
#
#   curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash
#
# rM Drive is one program with nothing to build.  This script:
#   1. installs FUSE 3 with your package manager, if it is missing
#      (Arch, Debian/Ubuntu, Fedora and openSUSE, and their derivatives)
#   2. downloads the newest rM Drive for your computer (x86_64 or ARM64)
#      to ~/.local/share/rmdrive
#   3. links the `rmdrive` command into ~/.local/bin and adds rM Drive to the
#      app menu
#
# An existing installation, including the older Python version of rM Drive
# and RMfuse, is replaced, keeping its login and settings.
#
# Settings, through environment variables (the old RMFUSE_ names work too):
#   RMDRIVE_REPO    GitHub repository to install from
#   RMDRIVE_BRANCH  branch whose builds to follow for updates
#   RMDRIVE_DIR     where to keep the program
#   RMDRIVE_BIN     where to put the `rmdrive` command
#
# Run with --uninstall to remove rM Drive: the program, the command, the app
# menu entry, start at login and the cache.  Your login and settings in
# ~/.config/rmdrive and your backups are kept.
#
# Run with --pr N to install the test build of pull request N instead (CI
# publishes one for every pull request; it's gone once the pull request is
# closed).  Running this script again without --pr, or installing the update
# rM Drive offers, goes back to the regular version.
#
# Run with --update to update an existing installation in place, without
# installing system packages (so without asking for a password); add
# --restart to restart the rM Drive service afterwards.  rM Drive's tray menu
# uses this.

set -euo pipefail

REPO="${RMDRIVE_REPO:-${RMFUSE_REPO:-https://github.com/KlimaRitter/rmdrive.git}}"
BRANCH="${RMDRIVE_BRANCH:-${RMFUSE_BRANCH:-master}}"
DIR="${RMDRIVE_DIR:-${RMFUSE_DIR:-$HOME/.local/share/rmdrive}}"
BIN="${RMDRIVE_BIN:-${RMFUSE_BIN:-$HOME/.local/bin}}"
# Where RMfuse, rM Drive's former name, was installed
OLD_DIR="$HOME/.local/share/rmfuse"

bold=$'\e[1m'; red=$'\e[31m'; green=$'\e[32m'; reset=$'\e[0m'
[ -t 1 ] || { bold=; red=; green=; reset=; }
step() { printf '\n%s==> %s%s\n' "$bold" "$*" "$reset"; }
fail() { printf '\n%sError: %s%s\n' "$red" "$*" "$reset" >&2; exit 1; }

UPDATE=0
RESTART=0
UNINSTALL=0
PR=""
while [ $# -gt 0 ]; do
    case "$1" in
        --update) UPDATE=1 ;;
        --restart) RESTART=1 ;;
        --uninstall) UNINSTALL=1 ;;
        --pr) PR="${2:-}"; shift ;;
        --pr=*) PR="${1#--pr=}" ;;
    esac
    shift
done
PR="${PR#\#}"
case "$PR" in
    ""|*[!0-9]*) [ -z "$PR" ] || fail "--pr needs the number of a pull request, like --pr 38" ;;
esac

# owner/name from the repository address
SLUG="$(printf '%s' "$REPO" | sed -E 's#^.*github\.com[:/]+##; s#\.git$##; s#/$##')"
if [ -n "$PR" ]; then
    RELEASE="https://github.com/$SLUG/releases/download/pr-$PR"
else
    RELEASE="${RMDRIVE_RELEASE_URL:-https://github.com/$SLUG/releases/download/latest}"
fi

download() {  # url file
    if command -v curl >/dev/null; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif command -v wget >/dev/null; then
        wget -q -O "$2" "$1"
    else
        fail "curl or wget is needed to download rM Drive"
    fi
}

if [ "$UNINSTALL" = 1 ]; then
    step "Removing rM Drive"
    # Stop the service, so the folder is unmounted
    for unit in rmdrive rmfuse; do
        systemctl --user stop "$unit" >/dev/null 2>&1 || true
    done
    for m in "$HOME/reMarkable" "$HOME/remarkable"; do
        if mountpoint -q "$m" 2>/dev/null; then
            fail "$m is still mounted; quit rM Drive from its menu, or run: fusermount3 -u $m"
        fi
    done
    if [ -x "$BIN/rmdrive" ]; then
        "$BIN/rmdrive" --autostart off >/dev/null 2>&1 || true
        "$BIN/rmdrive" --menu-entry off >/dev/null 2>&1 || true
    fi
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    config="${XDG_CONFIG_HOME:-$HOME/.config}"
    cache="${XDG_CACHE_HOME:-$HOME/.cache}"
    for name in rmdrive rmfuse; do
        systemctl --user disable "$name" >/dev/null 2>&1 || true
        rm -f "$config/systemd/user/$name.service"
        rm -f "$data/applications/$name.desktop" "$data/icons/hicolor/scalable/apps/$name.svg"
        rm -f "$BIN/$name"
        rm -rf "$cache/$name"
    done
    systemctl --user daemon-reload >/dev/null 2>&1 || true
    rm -rf "$DIR" "$OLD_DIR"
    # The empty mount folders
    rmdir "$HOME/reMarkable" "$HOME/remarkable" 2>/dev/null || true
    printf '\n%srM Drive is removed.%s\n' "$green" "$reset"
    echo "Kept: your login and settings in $config/rmdrive, and your backups"
    echo "(~/reMarkable-backup, unless you chose another folder)."
    echo "To remove the login and settings too:  rm -rf $config/rmdrive"
    exit 0
fi

case "$(uname -m)" in
    x86_64|amd64) ARCH=x86_64 ;;
    aarch64|arm64) ARCH=aarch64 ;;
    *) fail "there is no ready-made rM Drive for $(uname -m) yet; build it from source with
    git clone $REPO && cd rmdrive/rust && cargo build --release" ;;
esac

# 1. FUSE ----------------------------------------------------------------------
if [ "$UPDATE" = 0 ] && ! command -v fusermount3 >/dev/null; then
    if [ "$(id -u)" -eq 0 ]; then
        SUDO=""
    elif command -v sudo >/dev/null; then
        SUDO="sudo"
    else
        fail "FUSE 3 (the fuse3 package) is needed; please install it, then run this script again"
    fi
    step "Installing FUSE 3 (you may be asked for your password)"
    if command -v pacman >/dev/null; then
        $SUDO pacman -S --needed --noconfirm fuse3
    elif command -v apt-get >/dev/null; then
        $SUDO apt-get update && $SUDO apt-get install -y fuse3
    elif command -v dnf >/dev/null; then
        $SUDO dnf install -y fuse3
    elif command -v zypper >/dev/null; then
        $SUDO zypper --non-interactive install fuse3
    else
        fail "unsupported system: install FUSE 3 (the fuse3 package) yourself, then run this script again"
    fi
fi

# 2. Program -------------------------------------------------------------------
if [ -n "$PR" ]; then
    step "Downloading the test build of pull request #$PR"
else
    step "Downloading rM Drive"
fi
mkdir -p "$DIR/bin"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
if [ -n "$PR" ]; then
    download "$RELEASE/rmdrive-$ARCH" "$tmp/rmdrive" ||
        fail "there is no test build for pull request #$PR (yet): it appears a few minutes after each push, and is removed once the pull request is closed.
See https://github.com/$SLUG/pull/$PR"
else
    download "$RELEASE/rmdrive-$ARCH" "$tmp/rmdrive" || fail "could not download $RELEASE/rmdrive-$ARCH"
fi
download "$RELEASE/version.json" "$tmp/version.json" || echo '{}' > "$tmp/version.json"
chmod +x "$tmp/rmdrive"
version="$("$tmp/rmdrive" --version)" || fail "the downloaded rM Drive does not run on this computer"
# Replace it in one step: rM Drive may be running from it
cp "$tmp/rmdrive" "$DIR/bin/rmdrive.new"
mv -f "$DIR/bin/rmdrive.new" "$DIR/bin/rmdrive"
commit="$(sed -nE 's/.*"commit": *"([0-9a-f]+)".*/\1/p' "$tmp/version.json")"
# Lets rM Drive know which version is installed, to look for updates
printf '{"repo": "%s", "branch": "%s", "commit": "%s", "dir": "%s"}\n' \
    "$REPO" "$BRANCH" "$commit" "$DIR" > "$DIR/rmdrive-install.json"

# 3. Command -------------------------------------------------------------------
# Replace RMfuse, rM Drive's former name: stop it and remove its copy.  rM
# Drive takes over its login, settings, start at login and app menu entry
# when it first runs.
was_running=0
if [ -d "$OLD_DIR" ] && [ "$OLD_DIR" != "$DIR" ]; then
    step "Replacing RMfuse with rM Drive (your login and settings are kept)"
    if systemctl --user is-active --quiet rmfuse 2>/dev/null; then
        was_running=1
        systemctl --user stop rmfuse || true
    fi
    rm -rf "$OLD_DIR"
fi
mkdir -p "$BIN"
ln -sf "$DIR/bin/rmdrive" "$BIN/rmdrive"
ln -sf "$DIR/bin/rmdrive" "$BIN/rmfuse"   # The old name keeps working
# The Python version of rM Drive kept its code and environment here
if [ -d "$DIR/venv" ] || [ -d "$DIR/src" ]; then
    step "Removing the old Python version (your login and settings are kept)"
    rm -rf "$DIR/venv" "$DIR/src" "$DIR/uv-env"
fi
"$BIN/rmdrive" --menu-entry on >/dev/null 2>&1 || echo "Note: could not add rM Drive to the app menu."
if systemctl --user is-enabled --quiet rmdrive 2>/dev/null; then
    # Point start at login at the new program
    "$BIN/rmdrive" --autostart on >/dev/null 2>&1 || true
fi

if [ -n "$PR" ]; then
    # Restart a running rM Drive, so the test build is what runs
    for unit in rmdrive rmfuse; do
        if systemctl --user is-active --quiet "$unit" 2>/dev/null; then
            systemctl --user restart "$unit"
        fi
    done
    printf '\n%s%s (test build of pull request #%s) is installed.%s\n' "$green" "$version" "$PR" "$reset"
    echo "If rM Drive was running outside its service, quit it from its menu and start it again."
    echo "To go back to the regular version, run this installer again without --pr,"
    echo "or install the update rM Drive offers."
    exit 0
fi

if [ "$UPDATE" = 1 ]; then
    echo "rM Drive is updated to ${commit:0:7}."
    if [ "$RESTART" = 1 ]; then
        # Right after the rename, the running copy may still be the old service
        for unit in rmdrive rmfuse; do
            if systemctl --user is-active --quiet "$unit" 2>/dev/null; then
                systemctl --user restart "$unit"
            fi
        done
    fi
    exit 0
fi

if [ "$was_running" = 1 ] && systemctl --user is-enabled --quiet rmdrive 2>/dev/null; then
    systemctl --user start rmdrive || true
fi
printf '\n%s%s is installed.%s\n' "$green" "$version" "$reset"
echo "You'll find it as \"rM Drive\" in your app menu."
case ":$PATH:" in
    *":$BIN:"*) cmd=rmdrive ;;
    *) cmd="$BIN/rmdrive"
       echo "Note: $BIN is not on your PATH, so use the full path $cmd,"
       echo "      or make 'rmdrive' work everywhere by running"
       echo "          echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.bashrc"
       echo "      and opening a new terminal (for zsh, use ~/.zshrc instead)." ;;
esac
cat <<EOF

To start it:
    $cmd -v

The first time, it asks for a one-time code from
    https://my.remarkable.com/device/desktop/connect
Your files then appear in ~/reMarkable.  To stop it, choose "Quit and
unmount" in its menu, or press Ctrl+C.

To mount it automatically whenever you log in:
    $cmd --autostart on
    systemctl --user start rmdrive

Updates are offered in rM Drive's menu.  To remove rM Drive, run this
installer with --uninstall.
EOF
