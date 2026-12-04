#!/bin/bash
# End-to-end test: mount the Rust rmdrive against the Python fake cloud and
# use the folder like a person would.  Needs root (or fusermount3), /dev/fuse
# and a Python environment with rM Drive's dependencies (PYTHON=...).
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
PYTHON=${PYTHON:-python3}
BIN=${BIN:-$HERE/../target/debug/rmdrive}
WORK=$(mktemp -d)
PORT=${PORT:-8765}
export HOME=$WORK/home RMDRIVE_AUTH_HOST=http://127.0.0.1:$PORT RMDRIVE_SYNC_HOST=http://127.0.0.1:$PORT
export STATE_FILE=$WORK/state.json
mkdir -p "$HOME/.config/rmdrive"
echo '{"devicetoken": "device-test"}' > "$HOME/.config/rmdrive/auth.json"
M=$HOME/mnt
FAILED=0
wait_for() { for _ in $(seq 50); do eval "$1" && return 0; sleep 0.2; done; return 1; }
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=1; fi; }

$PYTHON -W ignore "$HERE/fake_cloud_server.py" "$PORT" > "$WORK/server.log" 2>&1 &
SERVER=$!
sleep 2
"$BIN" -v --no-tray --no-notifications "$M" > "$WORK/rmdrive.log" 2>&1 &
RMDRIVE=$!
for _ in $(seq 100); do mountpoint -q "$M" && break; sleep 0.1; done

check "mounted" "mountpoint -q '$M'"
check "lists documents" "ls '$M' | grep -qx 'Sketch.pdf'"
check "'/' in names shown as ∕" "ls '$M' | grep -qx 'Report∕2024.pdf'"
# Thumbnail makers and indexers don't make it download or draw anything
mkdir -p "$WORK/bin" && cp "$(command -v head)" "$WORK/bin/evince-thumbnailer"
check "thumbnailer refused before first open" "! '$WORK/bin/evince-thumbnailer' -c 5 '$M/Sketch.pdf' 2>/dev/null"
check "notebook renders to PDF" "head -c 5 '$M/Sketch.pdf' | grep -q '%PDF-'"
check "thumbnailer gets an opened document" "'$WORK/bin/evince-thumbnailer' -c 5 '$M/Sketch.pdf' | grep -q '%PDF-'"
check "subfolder" "ls '$M/Projects' | grep -qx 'Paper.pdf'"
check ".mode reads" "grep -qx annot '$M/.mode'"
echo raw > "$M/.mode"
check "raw mode shows zips" "unzip -l '$M/Sketch.zip' | grep -q 'p1.rm'"
cp "$M/Sketch.zip" "$WORK/sketch.zip"
echo meta > "$M/.mode"
check "meta mode shows JSON" "grep -q visibleName '$M/Sketch'"
check "bad mode refused" "! (echo bogus > '$M/.mode') 2>/dev/null"
echo annot > "$M/.mode"
"$BIN" --backup "$WORK/backup" > "$WORK/backup.log" 2>&1
check "backup" "test -f '$WORK/backup/.rmdrive-backup.json' && test -f '$WORK/backup/Sketch.zip' && test -f '$WORK/backup/Projects/Paper.zip'"
"$BIN" --backup "$WORK/backup" > "$WORK/backup.log" 2>&1
check "backup is incremental" "grep -q '0 saved, 4 unchanged' '$WORK/backup.log'"
# Reporting a document (over the session bus, as the app window does; run
# this script under dbus-run-session to include these)
if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    call() { busctl --user --json=short call io.github.KlimaRitter.rmdrive /io/github/KlimaRitter/rmdrive io.github.KlimaRitter.rmdrive.Settings "$@"; }
    field() { $PYTHON -c "import json,sys; print(json.loads(json.load(sys.stdin)['data'][0])$1)"; }
    call Report s "$M/Sketch.pdf" > "$WORK/report.json" 2>&1
    check "report draws the document again" "field \"['details']\" < '$WORK/report.json' | grep -q '^OK: 1 page,'"
    check "report leaves out the name" "! field \"['details']+''.join(json.loads(json.load(open('$WORK/report.json'))['data'][0])['log'])\" < '$WORK/report.json' | grep -q Sketch"
    check "report lists page formats" "field \"['details']\" < '$WORK/report.json' | grep -q '| v6 |'"
    ID=$(field "['id']" < "$WORK/report.json")
    call SaveReportFiles s "$ID" > "$WORK/files.json" 2>&1
    FILES=$($PYTHON -c "import json,sys; print(json.load(sys.stdin)['data'][0])" < "$WORK/files.json")
    check "report files saved" "test -f '$FILES/document.zip' && head -c 5 '$FILES/rmdrive.pdf' | grep -q '%PDF-'"
    check "report files anonymised" "! unzip -p '$FILES/document.zip' '*.metadata' | grep -q Sketch"
fi
# (The fake cloud names each blob after its last upload, so the copies
# uploaded below would stop the originals from downloading: back up first.)
mkdir "$M/New"
check "mkdir" "test -d '$M/New'"
cp "$M/Projects/Paper.pdf" "$WORK/paper.pdf"
cp "$WORK/paper.pdf" "$M/New/Uploaded.pdf"
# Uploading finishes after close() returns
check "upload PDF" "wait_for \"ls '$M/New' | grep -qx Uploaded.pdf\""
check "refuse .txt" "! (echo hi > '$M/notes.txt') 2>/dev/null"
cp "$WORK/sketch.zip" "$M/New/Copy.zip"
check "import raw zip" "wait_for \"ls '$M/New' | grep -qx Copy.pdf\""
mv "$M/Report∕2024.pdf" "$M/Projects/Renamed.pdf"
check "rename and move" "ls '$M/Projects' | grep -qx Renamed.pdf"
rm "$M/Projects/Renamed.pdf"
check "delete moves to trash" "ls '$M/.trash' | grep -qx Renamed.pdf"
mkdir -p "$M/.Trash-0/files" "$M/.Trash-0/info"
mv "$M/Paper.pdf" "$M/.Trash-0/files/Paper.pdf"
check "desktop trash moves to trash" "ls '$M/.trash' | grep -qx Paper.pdf"
check "desktop trash hidden" "! ls -a '$M' | grep -q Trash-0"
check "rmdir refuses non-empty" "! rmdir '$M/New' 2>/dev/null"
if [ -n "${FILES:-}" ]; then
    check "anonymised zip still imports" "cp '$FILES/document.zip' '$M/New/Reported.zip' && wait_for \"ls '$M/New' | grep -qx Reported.pdf\""
fi
kill -USR1 $SERVER; sleep 1
check "cloud consistent" "grep -q '\"Copy\"' '$STATE_FILE'"
# Quits quickly even while a program is still in the folder (a file
# manager window showing it, say)
sh -c 'cd "$1" && exec sleep 30' _ "$M" & HOLDER=$!
sleep 0.2
QUIT_START=$(date +%s%N)
kill -TERM $RMDRIVE; wait $RMDRIVE
QUIT_MS=$(( ($(date +%s%N) - QUIT_START) / 1000000 ))
check "quits within 2 s while the folder is in use ($QUIT_MS ms)" "[ $QUIT_MS -lt 2000 ]"
check "unmounted on quit" "! mountpoint -q '$M'"
kill $HOLDER 2>/dev/null
kill $SERVER
[ $FAILED = 0 ] && rm -rf "$WORK" || echo "Logs in $WORK"
exit $FAILED
