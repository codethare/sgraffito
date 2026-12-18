#!/usr/bin/env bash
# End-to-end check for selecting transcript text in the AI panel: a multi-line answer, a drag over
# part of its second line, and a screenshot in which only that part is lit — not the whole first
# line of the bubble (cosmic-text's highlight marks every line a cursor's line is not, unless the
# caller drops the lines outside the range first).
#
# Usage: scripts/smoke-ai-select.sh [path to the binary]
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet
bin=$(realpath "${1:-target/debug/sgraffito}")
vinject=$(realpath target/debug/examples/vinject)
port=18797
work=$(mktemp -d /tmp/sgraffito-sel3.XXXXXX)
pids=()
cleanup() { for p in "${pids[@]+"${pids[@]}"}"; do kill "$p" 2>/dev/null || true; done; wait 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT
export XDG_RUNTIME_DIR="$work/rt" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
unset WAYLAND_DISPLAY
export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME/sgraffito" "$XDG_CONFIG_HOME/sgraffito"
chmod 700 "$XDG_RUNTIME_DIR"
cat > "$work/model.py" <<'PY'
import http.server, json, socketserver, os
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('content-length', 0)); self.rfile.read(n)
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        answer = 'alpha beta gamma delta\nsecond beta line here\n```mermaid\nmindmap\n  root((Robot))\n    Sensors\n```\n'
        for piece in [answer[i:i+7] for i in range(0, len(answer), 7)]:
            self.wfile.write(f"data: {json.dumps({'choices':[{'delta':{'content':piece}}]})}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n"); self.wfile.flush()
    def log_message(self, *a): pass
socketserver.TCPServer.allow_reuse_address = True
with socketserver.TCPServer(("127.0.0.1", int(os.environ.get('PORT','18797'))), H) as s:
    s.serve_forever()
PY
PORT=$port python3 "$work/model.py" 2> "$work/model.log" &
pids+=($!)
sleep 0.4
printf 'output HEADLESS-1 resolution 900x700\nxwayland disable\n' > "$work/sway.conf"
sway -c "$work/sway.conf" > "$work/sway.log" 2>&1 &
pids+=($!)
sock=""
for _ in $(seq 60); do sock=$(ls "$XDG_RUNTIME_DIR" 2>/dev/null | grep -E '^wayland-[0-9]+$' | head -1 || true); [ -n "$sock" ] && break; sleep 0.1; done
[ -n "$sock" ] || { echo "FAIL: sway"; exit 1; }
export WAYLAND_DISPLAY="$sock"
cat > "$XDG_CONFIG_HOME/sgraffito/config.toml" <<TOML
[ai]
base_url = "http://127.0.0.1:$port/v1"
model = "fake"
api_key = "test"
timeout_secs = 20
TOML
"$bin" daemon > "$work/daemon.log" 2>&1 &
pids+=($!)
for _ in $(seq 80); do grep -q "daemon started" "$work/daemon.log" 2>/dev/null && break; sleep 0.1; done
"$bin" edit > /dev/null
sleep 0.5
"$vinject" 900x700 seq <<VINJECT
key i
sleep 400
key g
key o
sleep 150
key Return
VINJECT
sleep 1.5
grim -t ppm "$work/before.ppm"
read -r x0 y_mid <<EOF
$(python3 - "$work/before.ppm" <<'PY'
import sys
d = open(sys.argv[1], 'rb').read(); head, px = d.split(b'255\n', 1)
w, h = map(int, head.split()[-2:])
# The first assistant bubble's two lines: bands of bright ink in the panel's log column.
def band_rows(y0, y1):
    out = []
    for y in range(y0, y1):
        xs = [x for x in range(525, 720) if max(px[(y*w+x)*3:(y*w+x)*3+3]) > 90]
        out.append(xs[0] if xs else None)
    return out
rows = band_rows(110, 200)
bands = []; cur = None
for i, x in enumerate(rows):
    if x is not None and cur is None: cur = (110 + i, x)
    elif x is None and cur is not None: bands.append((cur[0], 110 + i - 1, cur[1])); cur = None
print(bands[1][2] + 1, (bands[1][0] + bands[1][1]) // 2)
PY
)
EOF
"$vinject" 900x700 seq <<VINJECT
move $x0 $y_mid
drag $x0 $y_mid $((x0 + 60)) $y_mid 10
sleep 400
VINJECT
sleep 0.5
grim -t ppm "$work/after.ppm"
python3 - "$work/before.ppm" "$work/after.ppm" "$y_mid" <<'PY'
import sys
def load(p):
    d = open(p, 'rb').read(); head, px = d.split(b'255\n', 1)
    w, h = map(int, head.split()[-2:])
    return w, h, px
w, h, before = load(sys.argv[1])
_, _, after = load(sys.argv[2])
ymid = int(sys.argv[3])
# The bubble's two lines sit around the mid row: 28 px line boxes.
def tint(px, y0, y1):
    n = 0
    for y in range(y0, y1):
        for x in range(525, 720):
            j = (y * w + x) * 3
            if px[j + 2] - px[j] > 25:
                n += 1
    return n
line1 = (ymid - 22, ymid - 8)
line2 = (ymid - 6, ymid + 8)
l1, l2 = tint(after, *line1), tint(after, *line2)
print(f"before tint line1={tint(before, *line1)} line2={tint(before, *line2)}; after tint line1={l1} line2={l2}")
assert l1 < 20, f"the unselected first line was lit too (tint={l1})"
assert l2 > 100, f"the selected part of the second line was not lit (tint={l2})"
PY

echo "PASS: the AI transcript selection lights only the lines it names"
