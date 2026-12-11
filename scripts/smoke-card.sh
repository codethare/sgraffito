#!/usr/bin/env bash
# End-to-end check for the selection card on headless sway: it appears when a marquee takes two shapes,
# a resting pointer opens that control's hint above it, and `Esc` folds the card away again — the three
# states the card animates through, read off the screen rather than off the state behind it.
#
# Usage: scripts/smoke-card.sh [path to the binary]
set -euo pipefail

cd "$(dirname "$0")/.."
if [ -z "${1:-}" ]; then
    cargo build --quiet || { echo "FAIL: the daemon did not build"; exit 1; }
fi
bin=$(realpath "${1:-target/debug/sgraffito}")
work=$(mktemp -d /tmp/sgraffito-card.XXXXXX)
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

board="$XDG_DATA_HOME/sgraffito/boards/Board 1.json"
mkdir -p "$(dirname "$board")"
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
            {"kind": "rect", "color": "#e01b24", "width": 2.0, "from": [400, 150], "to": [480, 210],
             "id": 2, "attach": [None, None]},
        ],
        "notes": [],
    },
}
json.dump(record, open(sys.argv[1], "w"))
PY

"$bin" daemon > "$work/daemon.log" 2>&1 &
daemon_pid=$!
for _ in $(seq 50); do
    grep -q "layer surface created" "$work/daemon.log" 2>/dev/null && break
    sleep 0.1
done
sleep 0.5
"$bin" edit > /dev/null
sleep 0.4

cargo build --example vinject > /dev/null 2>&1 || fail "the input injector did not build"
vinject=target/debug/examples/vinject

# The tool is armed before the drag: a fresh session starts with the pen, and a pen drag would draw.
"$vinject" 800x600 seq <<VINJECT
key v
sleep 300
drag 200 140 500 220 12
sleep 700
VINJECT
sleep 0.5
grim -t ppm "$work/held.ppm" 2>/dev/null || fail "grim screenshot failed"

# The card is bottom-centre at 800x600: 18 from the bottom, 30 high, 414 wide, so it spans
# x 193..607 and y 552..582. The hint's pill sits 8 above it, 24 high.
ink() {
    python3 - "$1" "$2" "$3" "$4" "$5" <<'PY'
import sys
path, x0, y0, x1, y1 = sys.argv[1], *map(int, sys.argv[2:])
d = open(path, 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
total = 0
for y in range(y0, y1):
    for x in range(x0, x1):
        j = (y * w + x) * 3
        if max(px[j:j + 3]) > 110:
            total += 1
print(total)
PY
}

held_card=$(ink "$work/held.ppm" 195 556 605 578)
[ "$held_card" -gt 400 ] || fail "the card did not appear with the selection (ink=$held_card)"
held_pill=$(ink "$work/held.ppm" 300 521 460 543)
[ "$held_pill" -eq 0 ] || fail "a hint was painted with no pointer on the card (ink=$held_pill)"

# The `space` control's centre: 193 + 58 + 4 + 92 + 4 + 26 = 377, on the card's middle row. The
# pointer has to still be there when the shutter opens: a vinject run that ends takes its virtual
# pointer with it, and the compositor then tells the daemon the pointer left, which folds the hint.
"$vinject" 800x600 seq <<VINJECT &
move 377 567
sleep 4000
VINJECT
pointer=$!
sleep 1.2
grim -t ppm "$work/hinted.ppm" 2>/dev/null || fail "grim screenshot failed"
kill "$pointer" 2>/dev/null || true
wait "$pointer" 2>/dev/null || true
sleep 0.3
hinted_pill=$(ink "$work/hinted.ppm" 300 521 460 543)
[ "$hinted_pill" -gt 30 ] || fail "resting on space opened no hint (ink=$hinted_pill)"

inject_esc() {
    "$vinject" 800x600 seq <<VINJECT
key Escape
sleep 600
VINJECT
}
inject_esc
sleep 0.6
grim -t ppm "$work/after.ppm" 2>/dev/null || fail "grim screenshot failed"
after_card=$(ink "$work/after.ppm" 195 556 605 578)
[ "$after_card" -eq 0 ] || fail "the card did not fold away with the selection (ink=$after_card)"
after_pill=$(ink "$work/after.ppm" 300 521 460 543)
[ "$after_pill" -eq 0 ] || fail "the hint stayed after the card folded (ink=$after_pill)"

if grep -q "drew [0-9]* unasked frames" "$work/daemon.log"; then
    fail "the card left the loop spinning"
fi

echo "PASS: the card arrives with the selection, hints under a resting pointer, and folds away"
