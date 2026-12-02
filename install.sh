#!/usr/bin/env bash
# Install (or update) RMfuse from source.
#
#   curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmfuse/master/install.sh | bash
#
# Supports Arch, Debian/Ubuntu, Fedora and openSUSE (and their derivatives).  It:
#   1. installs FUSE 3, a C toolchain, git and Python with your package manager
#   2. downloads RMfuse to ~/.local/share/rmfuse (or updates it there)
#   3. builds it in its own Python environment (with Python 3.12 through uv
#      if your system Python is older than 3.10)
#   4. links the `rmfuse` command into ~/.local/bin
#
# Settings, through environment variables:
#   RMFUSE_REPO    git repository to install from
#   RMFUSE_BRANCH  branch to install
#   RMFUSE_DIR     where to keep the code and its environment
#   RMFUSE_BIN     where to put the `rmfuse` command
#
# Run with --uninstall to remove what this script installed (your login
# tokens in ~/.config/rmfuse are kept).
#
# Run with --update to update an existing installation in place, without
# installing system packages (so without asking for a password); add
# --restart to restart the RMfuse service afterwards.  RMfuse's tray menu
# uses this.

set -euo pipefail

REPO="${RMFUSE_REPO:-https://github.com/KlimaRitter/rmfuse.git}"
BRANCH="${RMFUSE_BRANCH:-master}"
DIR="${RMFUSE_DIR:-$HOME/.local/share/rmfuse}"
BIN="${RMFUSE_BIN:-$HOME/.local/bin}"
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
    # Lets RMfuse know which version is installed, to look for updates
    local commit
    commit="$(git -C "$DIR/src" rev-parse HEAD 2>/dev/null || true)"
    printf '{"repo": "%s", "branch": "%s", "commit": "%s", "dir": "%s"}\n' \
        "$REPO" "$BRANCH" "$commit" "$DIR" > "$DIR/venv/rmfuse-install.json"
}

if [ "$UPDATE" = 1 ]; then
    [ -x "$DIR/venv/bin/python" ] && [ -d "$DIR/src/.git" ] ||
        fail "RMfuse isn't installed in $DIR; run the installer without --update"
    step "Updating RMfuse ($BRANCH)"
    git -C "$DIR/src" fetch --depth 1 origin "$BRANCH"
    git -C "$DIR/src" checkout -q -B "$BRANCH" FETCH_HEAD
    # Upgrade in place: RMfuse may be running from this environment
    if [ -x "$DIR/venv/bin/pip" ]; then
        # rmrl is no longer used; it held back other packages
        "$DIR/venv/bin/pip" uninstall --quiet --yes rmrl >/dev/null 2>&1 || true
        "$DIR/venv/bin/pip" install --quiet --upgrade "$DIR/src[pyfuse3]" &&
            "$DIR/venv/bin/pip" install --quiet --force-reinstall --no-deps "$DIR/src" ||
            fail "could not update RMfuse"
    else
        uv="$(command -v uv || echo "$DIR/uv-env/bin/uv")"
        [ -x "$uv" ] || fail "could not find the tool to update RMfuse; run the full installer"
        "$uv" pip uninstall --quiet --python "$DIR/venv/bin/python" rmrl >/dev/null 2>&1 || true
        "$uv" pip install --quiet --upgrade --python "$DIR/venv/bin/python" "$DIR/src[pyfuse3]" &&
            "$uv" pip install --quiet --python "$DIR/venv/bin/python" --reinstall-package rmfuse \
                "$DIR/src" ||
            fail "could not update RMfuse"
    fi
    record_install
    "$DIR/venv/bin/rmfuse" --menu-entry on >/dev/null 2>&1 || true
    echo "RMfuse is updated to $(git -C "$DIR/src" rev-parse --short HEAD)."
    if [ "$RESTART" = 1 ] && systemctl --user is-active --quiet rmfuse 2>/dev/null; then
        systemctl --user restart rmfuse
    fi
    exit 0
fi

if [ "${1:-}" = "--uninstall" ]; then
    step "Removing RMfuse"
    if mountpoint -q "$HOME/remarkable" 2>/dev/null; then
        fail "$HOME/remarkable is still mounted; run: fusermount3 -u ~/remarkable"
    fi
    if [ -x "$BIN/rmfuse" ]; then
        "$BIN/rmfuse" --autostart off >/dev/null 2>&1 || true
        "$BIN/rmfuse" --menu-entry off >/dev/null 2>&1 || true
    fi
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    rm -f "$data/applications/rmfuse.desktop" "$data/icons/hicolor/scalable/apps/rmfuse.svg"
    rm -f "$BIN/rmfuse"
    rm -rf "$DIR"
    echo "Removed $DIR, $BIN/rmfuse and the app menu entry."
    echo "Your login tokens are still in ~/.config/rmfuse; delete that folder to remove them."
    exit 0
fi

if [ "$(id -u)" -eq 0 ]; then
    SUDO=""
    echo "Note: running as root; RMfuse will be installed for root only."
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
step "Downloading RMfuse ($BRANCH)"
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
    step "Building RMfuse with $("$PYTHON" --version)"
    if ! build_with_system_python; then
        step "That did not work; trying again with Python $FALLBACK_PYTHON"
        build_with_uv || fail "could not build RMfuse; please send the messages above"
    fi
else
    step "Building RMfuse with Python $FALLBACK_PYTHON (your $("$PYTHON" --version) is too old)"
    build_with_uv || fail "could not build RMfuse; please send the messages above"
fi

# 4. Command -----------------------------------------------------------------
mkdir -p "$BIN"
ln -sf "$DIR/venv/bin/rmfuse" "$BIN/rmfuse"
version="$("$BIN/rmfuse" --version)" || fail "rmfuse was installed but does not run"
record_install
"$BIN/rmfuse" --menu-entry on >/dev/null || echo "Note: could not add RMfuse to the app menu."

printf '\n%sRMfuse %s is installed.%s\n' "$green" "$version" "$reset"
echo "You'll find it as \"reMarkable Cloud\" in your app menu."
case ":$PATH:" in
    *":$BIN:"*) cmd=rmfuse ;;
    *) cmd="$BIN/rmfuse"
       echo "Note: $BIN is not on your PATH, so use the full path $cmd,"
       echo "      or make 'rmfuse' work everywhere by running"
       echo "          echo 'export PATH=\"$BIN:\$PATH\"' >> ~/.bashrc"
       echo "      and opening a new terminal (for zsh, use ~/.zshrc instead)." ;;
esac
cat <<EOF

To start it:
    mkdir -p ~/remarkable
    $cmd -v ~/remarkable

The first time, it asks for a one-time code from
    https://my.remarkable.com/device/desktop/connect
Your files then appear in ~/remarkable.  To stop it:
    fusermount3 -u ~/remarkable

To mount it automatically whenever you log in:
    $cmd --autostart on
    systemctl --user start rmfuse

To update later, run this installer again.  To remove RMfuse, run it with --uninstall.
EOF
