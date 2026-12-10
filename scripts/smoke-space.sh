#!/usr/bin/env bash
# End-to-end check for `space` on headless sway: a marquee selects a row of shapes held together by a
# bound line, `S` lays them out with equal gaps and bends the line around the note in its way, the
# screen shows the new layout and the card's `space` control, and `Ctrl+Z` puts every coordinate back.
#
# Usage: scripts/smoke-space.sh [path to the binary]
set -euo pipefail

cd "$(dirname "$0")/.."
if [ -z "${1:-}" ]; then
    cargo build --quiet || { echo "FAIL: the daemon did not build"; exit 1; }
fi
bin=$(realpath "${1:-target/debug/sgraffito}")
work=$(mktemp -d /tmp/sgraffito-space.XXXXXX)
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
[ -n "$sock" ] || { echo "FAIL: sway did not start"; cat "$work/sway.log"; exit 1; }
export WAYLAND_DISPLAY="$sock"

fail() { echo "FAIL: $1"; echo "--- daemon.log"; tail -30 "$work/daemon.log"; exit 1; }
start_daemon() {
    "$bin" daemon > "$work/daemon.log" 2>&1 &
    daemon_pid=$!
    for _ in $(seq 50); do
        grep -q "layer surface created" "$work/daemon.log" 2>/dev/null && break
        sleep 0.1
    done
    sleep 0.5
}

# Seeded before the first start: with no index, the daemon reads the board records that are there, so
# the drawing is the one under test and no pointer gesture has to draw it.
board="$XDG_DATA_HOME/sgraffito/boards/Board 1.json"
mkdir -p "$(dirname "$board")"

# Two rectangles, a sticky note between them, and a line bound to both rectangles; the line runs
# through the note, so once the row is spaced the line has to go round it.
python3 - "$board" <<'PY'
import json, sys
record = {
    "version": 9,
    "name": "Board 1",
    "board": {
        "strokes": [],
        "texts": [],
        "shapes": [
            {"kind": "rect", "color": "#e01b24", "width": 2.0, "from": [220, 150], "to": [300, 210],
             "id": 1, "attach": [None, None]},
            {"kind": "rect", "color": "#e01b24", "width": 2.0, "from": [560, 220], "to": [640, 280],
             "id": 2, "attach": [None, None]},
            {"kind": "line", "color": "#e01b24", "width": 2.0, "from": [300, 180], "to": [560, 250],
             "id": 3, "attach": [{"shape": 1, "at": [1.0, 0.0]}, {"shape": 2, "at": [-1.0, 0.0]}]},
        ],
        "notes": [
            {"x": 380, "y": 150, "w": 90, "h": 90, "color": "#f9e2af", "text": "",
             "created": "2026/01/01"},
        ],
    },
}
json.dump(record, open(sys.argv[1], "w"))
PY

start_daemon
"$bin" edit > /dev/null
sleep 0.4

cargo build --example vinject > /dev/null 2>&1 || fail "the input injector did not build"
vinject=target/debug/examples/vinject
inject() { "$vinject" 800x600 "$@" > /dev/null 2>&1 || true; }

# Everything is inside this marquee: two rectangles 80x60, one 90x90 note, and the line between them.
# The tool is armed first — a fresh session starts with the pen, and a pen drag would draw instead — and
# the events are spaced out, because a press and a release in one batch are one frame to the daemon.
"$vinject" 800x600 seq <<VINJECT
key v
sleep 300
drag 210 140 650 290 12
sleep 600
VINJECT
sleep 0.5
grim -t ppm "$work/before.ppm" 2>/dev/null || fail "grim screenshot failed"
python3 - "$work/before.ppm" <<'PY' || exit 1
import sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
# The card's `space` control: five letters, drawn between `duplicate` and `move to board` at the
# bottom centre of an 800x600 screen.
ink = sum(
    1
    for y in range(566, 598)
    for x in range(351, 404)
    if max(px[(y * w + x) * 3:(y * w + x) * 3 + 3]) > 110
)
assert ink > 20, f"no `space` control on the card (ink={ink})"
PY

inject key s
sleep 1.4
grep -q "spaced the selection" "$work/daemon.log" || fail "the daemon did not space the selection"

python3 - "$board" <<'PY' || exit 1
import json, sys
record = json.load(open(sys.argv[1]))
board = record["board"]
shapes = {s["id"]: s for s in board["shapes"]}
notes = board["notes"]

def grown(shape):
    # `Shape::bounds` grows by half the stroke width plus one pixel of anti-aliasing.
    pad = shape["width"] / 2.0 + 1.0
    x0, x1 = sorted([shape["from"][0], shape["to"][0]])
    return x0 - pad, x1 + pad

def note_box(note):
    return note["x"], note["x"] + note["w"]

# The run reads A, note, B left to right, each box exactly 32 from the next.
a = grown(shapes[1])
note = note_box(notes[0])
b = grown(shapes[2])
gap = note[0] - a[1]
assert 1.0 < gap < 40.0, f"the note is not after the first box: {a} {note}"
assert abs(gap - 32.0) < 0.02, f"the gap is {gap}"
assert abs((b[0] - note[1]) - 32.0) < 0.02, f"the gap is {b[0] - note[1]}"
assert note[0] > 380.0, "the note did not take part in the run"

line = shapes[3]
assert len(line.get("points") or []) == 1, f"the line has {len(line.get('points') or [])} points"
assert line.get("roundness") == 2, f"roundness is {line.get('roundness')}"
# The bend is off the straight line, not on it.
mid = (line["from"][1] + line["to"][1]) / 2.0
assert abs(line["points"][0][1] - mid) > 1.0, "the bend sits on the straight line"
# Both ends still meet their rectangles.
assert abs(line["from"][0] - shapes[1]["to"][0]) < 0.5, f"{line['from']} vs {shapes[1]['to']}"
assert abs(line["to"][0] - shapes[2]["from"][0]) < 0.5, f"{line['to']} vs {shapes[2]['from']}"

# No two closed shapes share space after the press. The run packs towards its own centre, and a shape
# the marquee never reached may now be underneath it; on this board the way out is short enough, so the
# board must not say they share it.
def box_of(shape):
    (x0, y0), (x1, y1) = shape["from"], shape["to"]
    return min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1)

closed = [box_of(s) for s in shapes.values() if s["kind"] not in ("line", "arrow")]
closed += [(n["x"], n["y"], n["x"] + n["w"], n["y"] + n["h"]) for n in notes]
def share(a, b):
    return a[0] < b[2] and b[0] < a[2] and a[1] < b[3] and b[1] < a[3]
overlapping = [(i, j) for i in range(len(closed)) for j in range(i + 1, len(closed)) if share(closed[i], closed[j])]
assert not overlapping, f"closed shapes share space: {overlapping} in {closed}"
PY

# The screen shows the new layout: the first rectangle is no longer at x 220, and a stroke is drawn
# where the board says it went.
sleep 0.5
grim -t ppm "$work/after.ppm" 2>/dev/null || fail "grim screenshot failed"
python3 - "$work/after.ppm" "$board" <<'PY' || exit 1
import json, sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
record = json.load(open(sys.argv[2]))
first = [s for s in record["board"]["shapes"] if s["id"] == 1][0]
def ink(x0, y0, x1, y1):
    return sum(
        1
        for y in range(int(y0), int(y1))
        for x in range(int(x0), int(x1))
        if max(px[(y * w + x) * 3:(y * w + x) * 3 + 3]) > 90
    )
assert first["from"][0] > 240.0, "the first rectangle did not move"
old = ink(220, 150, 300, 210)
new = ink(first["from"][0] - 4, first["from"][1] - 4,
          first["from"][0] + 40, first["from"][1] + 40)
assert new > 40, f"nothing is drawn where the rectangle went (ink={new})"
PY

# One undo step puts every coordinate back, bend and style included.
inject key ctrl+z
sleep 1.4
python3 - "$board" <<'PY' || exit 1
import json, sys
record = json.load(open(sys.argv[1]))
board = record["board"]
shapes = {s["id"]: s for s in board["shapes"]}
assert shapes[1]["from"] == [220.0, 150.0], shapes[1]["from"]
assert shapes[2]["from"] == [560.0, 220.0], shapes[2]["from"]
note = board["notes"][0]
assert note["x"] == 380.0, note["x"]
line = shapes[3]
assert not line.get("points"), "the bend survived the undo"
assert line.get("roundness") is None, "the rounded style survived the undo"
assert abs(line["from"][0] - 300.0) < 0.5 and abs(line["to"][0] - 560.0) < 0.5, line
PY

echo "PASS: space - gaps, a note in the run, a line bent round it, and one undo back"
