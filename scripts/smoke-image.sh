#!/usr/bin/env bash
# End-to-end check for inserted pictures on headless sway: the control command, the asset beside the
# boards, the pixels on screen, undo, the startup sweep, and the placeholder for a lost asset.
#
# Usage: scripts/smoke-image.sh [path to the binary]
set -euo pipefail

cd "$(dirname "$0")/.."
if [ -z "${1:-}" ]; then
    cargo build --quiet || { echo "FAIL: the daemon did not build"; exit 1; }
fi
bin=$(realpath "${1:-target/debug/sgraffito}")
work=$(mktemp -d /tmp/sgraffito-image.XXXXXX)
sway_pid=""
daemon_pid=""

cleanup() {
    [ -n "$daemon_pid" ] && kill "$daemon_pid" 2>/dev/null || true
    [ -n "$sway_pid" ] && kill "$sway_pid" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

export XDG_RUNTIME_DIR="$work/rt"
export XDG_DATA_HOME="$work/data"
export XDG_CONFIG_HOME="$work/config"
unset WAYLAND_DISPLAY
export WLR_BACKENDS=headless
export WLR_HEADLESS_OUTPUTS=1
export WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME/sgraffito"
chmod 700 "$XDG_RUNTIME_DIR"

printf 'output HEADLESS-1 resolution 800x600\nxwayland disable\n' > "$work/sway.conf"
sway -c "$work/sway.conf" > "$work/sway.log" 2>&1 &
sway_pid=$!
sock=""
for _ in $(seq 50); do
    sock=$(ls "$XDG_RUNTIME_DIR" 2>/dev/null | grep -E '^wayland-[0-9]+$' | head -1 || true)
    [ -n "$sock" ] && break
    sleep 0.1
done
[ -n "$sock" ] || { echo "FAIL: sway did not start"; ls -la "$XDG_RUNTIME_DIR"; cat "$work/sway.log"; exit 1; }
export WAYLAND_DISPLAY="$sock"

# A 40x40 red PNG, made here so the check needs no image tool: a colour type 2, 8-bit, non-interlaced
# file is an IHDR, one deflated scanline per row and an IEND, each with a CRC.
python3 - "$work/red.png" <<'PY'
import struct, sys, zlib
w = h = 40
def chunk(tag, data):
    return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data) & 0xffffffff)
raw = (b'\x00' + bytes([220, 20, 20]) * w) * h
png = (b'\x89PNG\r\n\x1a\n'
       + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
       + chunk(b'IDAT', zlib.compress(raw, 9))
       + chunk(b'IEND', b''))
open(sys.argv[1], 'wb').write(png)
PY

"$bin" daemon > "$work/daemon.log" 2>&1 &
daemon_pid=$!
fail() { echo "FAIL: $1"; echo "--- daemon.log"; tail -30 "$work/daemon.log"; exit 1; }
for _ in $(seq 50); do
    grep -q "layer surface created" "$work/daemon.log" 2>/dev/null && break
    sleep 0.1
done
sleep 0.8

# 1. locked: the command refuses, and says so
out=$("$bin" image "$work/red.png" 2>&1 || true)
case "$out" in
    *"not editing"*) ;;
    *) fail "a locked daemon answered '$out'" ;;
esac

"$bin" edit > /dev/null
sleep 0.4

# 2. the insert itself
out=$("$bin" image "$work/red.png" --at 300 300 2>&1 || true)
[ "$out" = "ok" ] || fail "insert answered '$out'"
sleep 1.4
asset=$(ls "$XDG_DATA_HOME"/sgraffito/assets/*.png 2>/dev/null | head -1 || true)
[ -n "$asset" ] || fail "no asset was written beside the boards"
board=$(ls "$XDG_DATA_HOME"/sgraffito/boards/*.json 2>/dev/null | head -1 || true)
python3 - "$board" "$(basename "$asset" .png)" <<'PY' || exit 1
import json, sys
record = json.load(open(sys.argv[1]))
name = sys.argv[2]
shapes = [s for s in record["board"]["shapes"] if s.get("kind") == "image"]
assert record["version"] == 9, record["version"]
assert shapes, "the board holds no image shape"
assert shapes[0]["file"] == name, f"the shape names {shapes[0].get('file')!r}, not {name!r}"
PY

# 3. the picture is on the screen, at the point it was placed
sleep 0.6
grim -t ppm "$work/after.ppm" 2>/dev/null || fail "grim screenshot failed"
python3 - "$work/after.ppm" <<'PY' || exit 1
import sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
def at(x, y):
    i = (y * w + x) * 3
    return px[i], px[i + 1], px[i + 2]
red = sum(1 for j in range(0, len(px), 3) if px[j] > 120 and px[j + 1] < 80 and px[j + 2] < 80)
assert red > 400, f"the picture is not on screen (red={red})"
assert at(300, 300)[0] > 120, f"the picture is not at its point: {at(300, 300)}"
PY

# 4. undo takes it back off the board, and the asset survives while the session runs
cargo build --example vinject > /dev/null 2>&1 || fail "the pointer injector did not build"
target/debug/examples/vinject 800x600 key ctrl+z > /dev/null 2>&1 || true
sleep 1.4
python3 - "$board" <<'PY' || exit 1
import json, sys
record = json.load(open(sys.argv[1]))
assert not [s for s in record["board"]["shapes"] if s.get("kind") == "image"], "undo left the picture on the board"
PY
[ -f "$asset" ] || fail "undo deleted the asset before the session ended"

# 5. a restart sweeps it: no board names it, and the undo history is gone
kill "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
"$bin" daemon > "$work/daemon2.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 50); do
    grep -q "layer surface created" "$work/daemon2.log" 2>/dev/null && break
    sleep 0.1
done
sleep 0.5
[ -f "$asset" ] && fail "the orphaned asset survived the restart"
grep -q "removed 1 unreferenced pictures" "$work/daemon2.log" || fail "the sweep said nothing"

# 6. a shape naming an asset that is not there paints a placeholder instead of crashing. The daemon
# is stopped first: a flush on the way out would write its own copy over an edited board file.
kill "$daemon_pid" 2>/dev/null || true
wait "$daemon_pid" 2>/dev/null || true
python3 - "$board" <<'PY'
import json, sys
p = sys.argv[1]
d = json.load(open(p))
d["board"]["shapes"].append({
    "kind": "image", "color": "#000000", "width": 0.0, "from": [500.0, 100.0],
    "to": [700.0, 260.0], "id": 99, "attach": [None, None], "file": "0" * 64,
})
json.dump(d, open(p, 'w'))
PY
"$bin" daemon > "$work/daemon3.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 50); do
    grep -q "layer surface created" "$work/daemon3.log" 2>/dev/null && break
    sleep 0.1
done
sleep 0.8
grim -t ppm "$work/missing.ppm" 2>/dev/null || fail "grim screenshot failed"
python3 - "$work/missing.ppm" <<'PY' || exit 1
import sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
ink = sum(1 for y in range(100, 260) for x in range(500, 700)
          if max(px[(y * w + x) * 3:(y * w + x) * 3 + 3]) > 40)
assert ink > 50, f"the placeholder painted nothing (ink={ink})"
assert ink < 28000, f"the placeholder filled its box (ink={ink})"
PY
grep -q "inserted image" "$work/daemon.log" || fail "the insert was not logged"

echo "PASS: pictures - placed, drawn, undone, swept, and placeholdered"
