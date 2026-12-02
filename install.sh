#!/usr/bin/env bash
# Install (or update) rM Drive, formerly RMfuse, from source.
#
#   curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash
#
# Supports Arch, Debian/Ubuntu, Fedora and openSUSE (and their derivatives).  It:
#   1. installs FUSE 3, a C toolchain, git and Python with your package manager
#   2. downloads rM Drive to ~/.local/share/rmdrive (or updates it there)
#   3. builds it in its own Python environment (with Python 3.12 through uv
#      if your system Python is older than 3.10)
#   4. links the `rmdrive` command into ~/.local/bin
#
# An existing RMfuse installation is replaced, keeping its login and settings.
#
# Settings, through environment variables (the old RMFUSE_ names work too):
#   RMDRIVE_REPO    git repository to install from
#   RMDRIVE_BRANCH  branch to install
#   RMDRIVE_DIR     where to keep the code and its environment
#   RMDRIVE_BIN     where to put the `rmdrive` command
#
# Run with --uninstall to remove what this script installed (your login
# tokens in ~/.config/rmdrive are kept).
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
# Used only when the system Python is too old
FALLBACK_PYTHON=3.12

bold=$'\e[1m'; red=$'\e[31m'; green=$'\e[32m'; reset=$'\e[0m'
[ -t 1 ] || { bold=; red=; green=; reset=; }
step() { printf '\n%s==> %s%s\n' "$bold" "$*" "$reset"; }
fail() { printf '\n%sError: %s%s\n' "$red" "$*" "$reset" >&2; exit 1; }

UPDATE=0
RESTART=0
for arg in "$@"; do
    case "$arg" in
        --update) UPDATE=1 ;;
        --restart) RESTART=1 ;;
    esac
done

record_install() {
    # Lets rM Drive know which version is installed, to look for updates
    local commit
    commit="$(git -C "$DIR/src" rev-parse HEAD 2>/dev/null || true)"
    printf '{"repo": "%s", "branch": "%s", "commit": "%s", "dir": "%s"}\n' \
        "$REPO" "$BRANCH" "$commit" "$DIR" > "$DIR/venv/rmdrive-install.json"
    rm -f "$DIR/venv/rmfuse-install.json"
}

if [ "$UPDATE" = 1 ]; then
    [ -x "$DIR/venv/bin/python" ] && [ -d "$DIR/src/.git" ] ||
        fail "rM Drive isn't installed in $DIR; run the installer without --update"
    step "Updating rM Drive ($BRANCH)"
    git -C "$DIR/src" fetch --depth 1 origin "$BRANCH"
    git -C "$DIR/src" checkout -q -B "$BRANCH" FETCH_HEAD
    # Upgrade in place: rM Drive may be running from this environment
    if [ -x "$DIR/venv/bin/pip" ]; then
        # rmrl is no longer used, and rmfuse is rM Drive's former name; remove
        # them first, so they don't take any of rM Drive's files with them
        "$DIR/venv/bin/pip" uninstall --quiet --yes rmrl rmfuse >/dev/null 2>&1 || true
        "$DIR/venv/bin/pip" install --quiet --upgrade "$DIR/src[pyfuse3]" &&
            "$DIR/venv/bin/pip" install --quiet --force-reinstall --no-deps "$DIR/src" ||
            fail "could not update rM Drive"
    else
        uv="$(command -v uv || echo "$DIR/uv-env/bin/uv")"
        [ -x "$uv" ] || fail "could not find the tool to update rM Drive; run the full installer"
        "$uv" pip uninstall --quiet --python "$DIR/venv/bin/python" rmrl rmfuse >/dev/null 2>&1 || true
        "$uv" pip install --quiet --upgrade --python "$DIR/venv/bin/python" "$DIR/src[pyfuse3]" &&
            "$uv" pip install --quiet --python "$DIR/venv/bin/python" --reinstall-package rmdrive \
                "$DIR/src" ||
            fail "could not update rM Drive"
    fi
    record_install
    mkdir -p "$BIN"
    ln -sf "$DIR/venv/bin/rmdrive" "$BIN/rmdrive"
    ln -sf "$DIR/venv/bin/rmdrive" "$BIN/rmfuse"   # The old name keeps working
    "$DIR/venv/bin/rmdrive" --menu-entry on >/dev/null 2>&1 || true
    echo "rM Drive is updated to $(git -C "$DIR/src" rev-parse --short HEAD)."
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

if [ "${1:-}" = "--uninstall" ]; then
    step "Removing rM Drive"
    for m in "$HOME/reMarkable" "$HOME/remarkable"; do
        if mountpoint -q "$m" 2>/dev/null; then
            fail "$m is still mounted; run: fusermount3 -u $m"
        fi
    done
    if [ -x "$BIN/rmdrive" ]; then
        "$BIN/rmdrive" --autostart off >/dev/null 2>&1 || true
        "$BIN/rmdrive" --menu-entry off >/dev/null 2>&1 || true
    fi
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    for name in rmdrive rmfuse; do
        rm -f "$data/applications/$name.desktop" "$data/icons/hicolor/scalable/apps/$name.svg"
        rm -f "$BIN/$name"
    done
    rm -rf "$DIR" "$OLD_DIR"
    echo "Removed $DIR, $BIN/rmdrive and the app menu entry."
    echo "Your login tokens are still in ~/.config/rmdrive; delete that folder to remove them."
    exit 0
fi

if [ "$(id -u)" -eq 0 ]; then
    SUDO=""
    echo "Note: running as root; rM Drive will be installed for root only."
elif command -v sudo >/dev/null; then
    SUDO="sudo"
else
    fail "sudo is needed to install system packages"
fi

# 1. System packages ---------------------------------------------------------
step "Installing system packages (you may be asked for your password)"
if command -v pacman >/dev/null; then
    $SUDO pacman -S --needed --noconfirm fuse3 base-devel pkgconf git python
elif command -v apt-get >/dev/null; then
    $SUDO apt-get update
    $SUDO apt-get install -y fuse3 libfuse3-dev build-essential pkg-config git \
        python3 python3-venv python3-dev curl
elif command -v dnf >/dev/null; then
    $SUDO dnf install -y fuse3 fuse3-devel gcc gcc-c++ make pkgconf-pkg-config git \
        python3 python3-devel curl
elif command -v zypper >/dev/null; then
    $SUDO zypper --non-interactive install fuse3 fuse3-devel gcc gcc-c++ make pkg-config \
        git python3 python3-devel curl
else
    fail "unsupported system: install FUSE 3 (with headers), a C compiler, pkg-config,
git and Python 3.10+ yourself, then run this script again"
fi

PYTHON="$(command -v python3 || command -v python || true)"
[ -n "$PYTHON" ] || fail "Python was not found after installing it"

# 2. Code --------------------------------------------------------------------
step "Downloading rM Drive ($BRANCH)"
if [ -d "$DIR/src/.git" ]; then
    git -C "$DIR/src" fetch --depth 1 origin "$BRANCH"
    git -C "$DIR/src" checkout -q -B "$BRANCH" FETCH_HEAD
else
    mkdir -p "$DIR"
    git clone --depth 1 -b "$BRANCH" "$REPO" "$DIR/src"
fi

# 3. Python environment ------------------------------------------------------
build_with_system_python() {
    rm -rf "$DIR/venv"
    "$PYTHON" -m venv "$DIR/venv" &&
        "$DIR/venv/bin/pip" install --quiet --upgrade pip &&
        "$DIR/venv/bin/pip" install --quiet "$DIR/src[pyfuse3]"
}

find_uv() {
    if command -v uv >/dev/null; then command -v uv; return; fi
    if command -v pacman >/dev/null &&
        $SUDO pacman -S --needed --noconfirm uv >&2; then
        command -v uv; return
    fi
    # Otherwise, get uv from PyPI into an environment of its own
    echo "Installing uv" >&2
    rm -rf "$DIR/uv-env"
    "$PYTHON" -m venv "$DIR/uv-env" >&2 &&
        "$DIR/uv-env/bin/pip" install --quiet uv >&2 &&
        echo "$DIR/uv-env/bin/uv"
}

build_with_uv() {
    local uv
    uv="$(find_uv)" || return 1
    rm -rf "$DIR/venv"
    "$uv" venv --quiet --python "$FALLBACK_PYTHON" "$DIR/venv" &&
        "$uv" pip install --quiet --python "$DIR/venv/bin/python" "$DIR/src[pyfuse3]"
}

if "$PYTHON" -c 'import sys; sys.exit(sys.version_info[:2] < (3, 10))'; then
    step "Building rM Drive with $("$PYTHON" --version)"
    if ! build_with_system_python; then
        step "That did not work; trying again with Python $FALLBACK_PYTHON"
        build_with_uv || fail "could not build rM Drive; please send the messages above"
    fi
else
    step "Building rM Drive with Python $FALLBACK_PYTHON (your $("$PYTHON" --version) is too old)"
    build_with_uv || fail "could not build rM Drive; please send the messages above"
fi

# 4. Command -----------------------------------------------------------------
# Replace RMfuse, rM Drive's former name: stop it and remove its copy.  rM Drive
# takes over its login, settings, start at login and app menu entry when it
# first runs.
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
ln -sf "$DIR/venv/bin/rmdrive" "$BIN/rmdrive"
ln -sf "$DIR/venv/bin/rmdrive" "$BIN/rmfuse"   # The old name keeps working
version="$("$BIN/rmdrive" --version)" || fail "rmdrive was installed but does not run"
record_install
"$BIN/rmdrive" --menu-entry on >/dev/null || echo "Note: could not add rM Drive to the app menu."

if [ "$was_running" = 1 ] && systemctl --user is-enabled --quiet rmdrive 2>/dev/null; then
    systemctl --user start rmdrive || true
fi
printf '\n%srM Drive %s is installed.%s\n' "$green" "$version" "$reset"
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
    mkdir -p ~/reMarkable
    $cmd -v ~/reMarkable

The first time, it asks for a one-time code from
    https://my.remarkable.com/device/desktop/connect
Your files then appear in ~/reMarkable.  To stop it:
    fusermount3 -u ~/reMarkable

To mount it automatically whenever you log in:
    $cmd --autostart on
    systemctl --user start rmdrive

To update later, run this installer again.  To remove rM Drive, run it with --uninstall.
EOF
