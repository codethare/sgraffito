#!/usr/bin/env bash
# End-to-end check for the rail's press feedback on headless sway: a held block paints the press fill
# and goes back to the plain plate (or the hover wash) on release, and a click — press and release
# between two frames — still flashes the fill long enough to be read.
#
# Usage: scripts/smoke-press.sh [path to the binary]
set -euo pipefail

cd "$(dirname "$0")/.."
if [ -z "${1:-}" ]; then
    cargo build --quiet || { echo "FAIL: the daemon did not build"; exit 1; }
fi
bin=$(realpath "${1:-target/debug/sgraffito}")
work=$(mktemp -d /tmp/sgraffito-press.XXXXXX)
sway_pid=""
daemon_pid=""
pointer=""

cleanup() {
    [ -n "${pointer:-}" ] && kill "$pointer" 2>/dev/null || true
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

grim -t ppm "$work/rest.ppm" 2>/dev/null || fail "grim screenshot failed"

# The `more` block: the rail stacks its blocks from a pad below the plate's top, and the last two are
# `more` and `lock` (30 px squares, 4 px apart, the lock's gap being the column's bottom pad). The
# plate's last painted row less pad, lock square and the pitch lands on `more`'s centre; x is one
# column in from the plate's edge. Located from the screenshot, so the height does not matter.
read -r more_y rail_bottom <<EOF
$(python3 - "$work/rest.ppm" <<'PY'
import sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
x = 29
last = None
for y in range(h):
    j = (y * w + x) * 3
    if max(px[j:j + 3]) > 12:
        last = y
print(last - 56, last)
PY
)
EOF

# Red and blue of one pixel, as the buffer holds them (premultiplied; the plate behind is black).
pixel() {
    python3 - "$1" "$2" "$3" <<'PY'
import sys
d = open(sys.argv[1], 'rb').read()
head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
x, y = int(sys.argv[2]), int(sys.argv[3])
j = (y * w + x) * 3
print(px[j], px[j + 2])
PY
}

read -r rest_r rest_b <<EOF
$(pixel "$work/rest.ppm" 29 "$more_y")
EOF
[ "$rest_r" -lt 14 ] && [ "$rest_b" -lt 14 ] || fail "the more block is painted at rest (r=$rest_r b=$rest_b)"

# A click: press and release with nothing between them, then sample every frame for a second. The
# press fill must appear in the trace — a click that never paints leaves a button that did nothing.
"$vinject" 800x600 seq <<VINJECT &
move 29 $more_y
sleep 200
click 29 $more_y
sleep 3000
VINJECT
pointer=$!
best=-999
flashed=0
for _ in $(seq 40); do
    grim -t ppm "$work/t.ppm" 2>/dev/null || continue
    read -r r b <<EOF
$(pixel "$work/t.ppm" 29 "$more_y")
EOF
    [ $((b - r)) -gt 40 ] && flashed=$((flashed + 1))
    [ $((b - r)) -gt "$best" ] && best=$((b - r))
done
[ "$best" -gt 40 ] || fail "a click never painted the press fill (bluest b-r=$best)"
[ "$flashed" -ge 2 ] || fail "the press fill flashed for one frame only (frames=$flashed)"
kill "$pointer" 2>/dev/null || true
wait "$pointer" 2>/dev/null || true
pointer=""
sleep 0.3

# A held press: the fill stays while the button is down, and the release puts it back.
"$vinject" 800x600 seq <<VINJECT &
move 29 $more_y
press 29 $more_y
sleep 4200
release 29 $more_y
sleep 4200
VINJECT
pointer=$!
sleep 1.4
grim -t ppm "$work/held.ppm" 2>/dev/null || fail "grim screenshot failed"
read -r hr hb <<EOF
$(pixel "$work/held.ppm" 29 "$more_y")
EOF
[ $((hb - hr)) -gt 40 ] || fail "the held block lost the press fill (r=$hr b=$hb)"
sleep 4.2
grim -t ppm "$work/released.ppm" 2>/dev/null || fail "grim screenshot failed"
read -r rr rb <<EOF
$(pixel "$work/released.ppm" 29 "$more_y")
EOF
diff=$((rb - rr))
[ "$diff" -lt 12 ] && [ "$diff" -gt -12 ] || fail "the press fill outlived the release (r=$rr b=$rb)"
kill "$pointer" 2>/dev/null || true
wait "$pointer" 2>/dev/null || true
pointer=""

if grep -q "drew [0-9]* unasked frames" "$work/daemon.log"; then
    fail "the press left the loop spinning"
fi

echo "PASS: a click flashes the press fill (${best} over ${flashed} frames), a held block keeps it (held r=$hr b=$hb), and the release puts back the wash (r=$rr b=$rb); rail bottom $rail_bottom"
