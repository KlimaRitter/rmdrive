#!/bin/bash
# Build rM Drive as an AppImage: one file with Python, rM Drive and all its
# libraries in it, which runs on any x86_64 Linux with glibc 2.31 or newer
# (Debian 11, Ubuntu 20.04, Fedora 32 and later) and FUSE 3.
#
# Runs inside an Ubuntu 20.04 container, whose old glibc is what makes the
# result run on older systems too:
#
#     docker run --rm -v "$PWD:/src" -w /src ubuntu:20.04 bash appimage/build.sh
#
# The AppImage is written to dist/.

set -euo pipefail

# Python from python-build-standalone: relocatable, with OpenSSL built in
PYTHON_URL=https://github.com/astral-sh/python-build-standalone/releases/download/20260718/cpython-3.12.13+20260718-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz
APPIMAGETOOL_URL=https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage

SRC=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/tmp/rmdrive-appimage}
APPDIR=$WORK/AppDir
OUT=$SRC/dist

if command -v apt-get >/dev/null && ! command -v gcc >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev \
        libfuse3-dev pkg-config patchelf file >/dev/null
fi

rm -rf "$WORK"
mkdir -p "$WORK" "$APPDIR/usr" "$OUT"

echo "Downloading Python"
curl -fsSL "$PYTHON_URL" | tar -xz -C "$APPDIR/usr"
PY=$APPDIR/usr/python/bin/python3

echo "Installing rM Drive and its libraries"
cp -r "$SRC" "$WORK/src"
rm -rf "$WORK/src/.git" "$WORK/src/dist" "$WORK/src/docs"
# This Python was built with clang and would compile pyfuse3 with it too
CC=gcc LDSHARED='gcc -pthread -shared' \
    "$PY" -m pip install --quiet --no-cache-dir --no-warn-script-location "$WORK/src"
VERSION=$("$PY" -c 'from importlib.metadata import version; print(version("rmdrive"))')

# pyfuse3 needs libfuse3, which not every system has: keep a copy next to
# it, and tell it to look there first.
EXT=$(find "$APPDIR"/usr/python/lib -path '*site-packages/pyfuse3/*.so' | head -n 1)
[ -n "$EXT" ] || { echo "pyfuse3 was not built" >&2; exit 1; }
LIBFUSE=$(ldd "$EXT" | awk '/libfuse3/ {print $3}')
cp -L "$LIBFUSE" "$(dirname "$EXT")/"
patchelf --set-rpath '$ORIGIN' "$EXT"

# Leave out what rM Drive never uses
"$PY" -m pip uninstall --quiet --yes pip
SITE=$(echo "$APPDIR"/usr/python/lib/python3.*)
rm -rf "$SITE"/{ensurepip,idlelib,tkinter,turtledemo,lib2to3,pydoc_data} \
       "$SITE"/lib-dynload/_tkinter* "$SITE"/test "$APPDIR"/usr/python/lib/{tcl,tk,itcl,thread}* \
       "$APPDIR"/usr/python/include "$APPDIR"/usr/python/share
find "$APPDIR" -name tests -path '*site-packages*' -prune -exec rm -rf {} +
"$APPDIR/usr/python/bin/python3" -m compileall -q -j 0 "$SITE" >/dev/null || true

cp "$SRC/appimage/AppRun" "$APPDIR/AppRun"
chmod +x "$APPDIR/AppRun"
cp "$SRC/rmdrive/icons/rmdrive.svg" "$APPDIR/rmdrive.svg"
cp "$SRC/rmdrive/icons/rmdrive.svg" "$APPDIR/.DirIcon"
cat > "$APPDIR/rmdrive.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=rM Drive
Comment=Open the files in your reMarkable Cloud as a folder
Exec=rmdrive --launch
Icon=rmdrive
Terminal=false
Categories=Utility;FileTools;
DESKTOP

echo "Packing the AppImage"
curl -fsSL -o "$WORK/appimagetool" "$APPIMAGETOOL_URL"
chmod +x "$WORK/appimagetool"
TARGET=$OUT/rM_Drive-$VERSION-x86_64.AppImage
ARCH=x86_64 "$WORK/appimagetool" --appimage-extract-and-run --no-appstream \
    "$APPDIR" "$TARGET" >"$WORK/appimagetool.log" 2>&1 || { cat "$WORK/appimagetool.log"; exit 1; }
ln -sf "$(basename "$TARGET")" "$OUT/rM_Drive-x86_64.AppImage"
echo "Built $TARGET ($(du -h "$TARGET" | cut -f1))"
