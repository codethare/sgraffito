#!/usr/bin/env bash
# End-to-end: a selection-scope answer rearranges the selected shapes in place instead of redrawing,
# against a fake endpoint, on headless sway.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet || { echo "FAIL: build"; exit 1; }
cargo build --example vinject --quiet || { echo "FAIL: vinject"; exit 1; }
bin=$(realpath target/debug/sgraffito)
vinject=$(realpath target/debug/examples/vinject)
port=18777
work=$(mktemp -d /tmp/sgraffito-patch.XXXXXX)
pids=()
cleanup() { for p in "${pids[@]+"${pids[@]}"}"; do kill "$p" 2>/dev/null || true; done; wait 2>/dev/null || true; }
keep=0
if [ -n "${KEEP:-}" ]; then keep=1; else trap cleanup EXIT; fi
export XDG_RUNTIME_DIR="$work/rt"
export XDG_DATA_HOME="$work/data"
export XDG_CONFIG_HOME="$work/config"
unset WAYLAND_DISPLAY
export WLR_BACKENDS=headless
export WLR_HEADLESS_OUTPUTS=1
export WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME/sgraffito" "$XDG_CONFIG_HOME/sgraffito"
chmod 700 "$XDG_RUNTIME_DIR"

# --- the fake model: one mermaid block naming two existing elements -------------------------------
cat > "$work/model.py" <<'PY'
import http.server, json, socketserver, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('content-length', 0))
        body = self.rfile.read(n).decode()
        self.server.saw = body
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        answer = ('Rearranged in place.\n```mermaid\nflowchart LR\n'
                  '  #1 Root --> #2 Child\n```\n')
        for piece in [answer[i:i+24] for i in range(0, len(answer), 24)]:
            chunk = {"choices": [{"delta": {"content": piece}}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()
        sys.stderr.write("SEEN:" + body.replace("\n", " ") + "\n")
    def log_message(self, *a):
        pass
socketserver.TCPServer.allow_reuse_address = True
with socketserver.TCPServer(("127.0.0.1", int(__import__('os').environ.get('PORT', '18777'))), H) as s:
    s.serve_forever()
PY
PORT=$port python3 "$work/model.py" 2> "$work/model.log" &
pids+=($!)
sleep 0.4

printf 'output HEADLESS-1 resolution 900x700\nxwayland disable\n' > "$work/sway.conf"
sway -c "$work/sway.conf" > "$work/sway.log" 2>&1 &
pids+=($!)
sock=""
for _ in $(seq 60); do
    sock=$(ls "$XDG_RUNTIME_DIR" 2>/dev/null | grep -E '^wayland-[0-9]+$' | head -1 || true)
    [ -n "$sock" ] && break
    sleep 0.1
done
[ -n "$sock" ] || { echo "FAIL: sway did not start"; cat "$work/sway.log"; exit 1; }
export WAYLAND_DISPLAY="$sock"

# Two rectangles, 300 apart, and a line binding them: the answer will move both.
board="$XDG_DATA_HOME/sgraffito/boards/Board 1.json"
mkdir -p "$(dirname "$board")"
python3 - "$board" <<'PY'
import json, sys
record = {"version": 9, "name": "Board 1", "board": {
    "strokes": [], "texts": [], "notes": [],
    "shapes": [
        {"kind": "rect", "color": "#e01b24", "width": 2.0, "from": [120, 220], "to": [220, 290],
         "id": 1, "attach": [None, None]},
        {"kind": "rect", "color": "#e01b24", "width": 2.0, "from": [420, 220], "to": [520, 290],
         "id": 2, "attach": [None, None]},
        {"kind": "line", "color": "#e01b24", "width": 2.0, "from": [220, 255], "to": [420, 255],
         "id": 3, "attach": [{"shape": 1, "at": [1.0, 0.0]}, {"shape": 2, "at": [-1.0, 0.0]}]},
    ]}}
json.dump(record, open(sys.argv[1], "w"))
PY
cat > "$XDG_CONFIG_HOME/sgraffito/config.toml" <<TOML
[ai]
base_url = "http://127.0.0.1:$port/v1"
model = "fake"
api_key = "test"
timeout_secs = 20
TOML
"$bin" daemon > "$work/daemon.log" 2>&1 &
pids+=($!)
for _ in $(seq 80); do
    grep -q "daemon started" "$work/daemon.log" 2>/dev/null && break
    sleep 0.1
done
"$bin" edit > /dev/null
sleep 0.5
layout=900x700

# Marquee both rectangles, open the selection's conversation and send an empty prompt.
# The tool is armed first — a fresh session starts with the pen, and a pen drag would draw instead.
"$vinject" "$layout" seq <<VINJECT
key v
sleep 300
drag 60 160 560 340 12
sleep 600
key shift+i
sleep 500
key Return
VINJECT
sleep 3.0
sleep 1.4
# The finished answer is a Pending reply (ADR 0013): nothing on the board moves until Accept.
python3 - "$board" <<'PY'
import json, sys
board = json.load(open(sys.argv[1]))["board"]
shapes = {s["id"]: s for s in board["shapes"]}
assert shapes[1]["from"] == [120.0, 220.0], "shape 1 moved before Accept"
assert shapes[2]["from"] == [420.0, 220.0], "shape 2 moved before Accept"
assert len(board["shapes"]) == 3, f"the pending patch changed the shapes: {len(board['shapes'])}"
PY
# `Ctrl`+`Enter` accepts it.
"$vinject" "$layout" key ctrl+Return
sleep 1.5

if ! grep -q "one of the elements listed" "$work/model.log"; then
    echo "FAIL: the request did not carry the patch prompt"
    echo "--- model log"; cat "$work/model.log"
    echo "--- daemon log"; tail -20 "$work/daemon.log"
    echo "work=$work"
    exit 1
fi
grep -q "#1 | rect" "$work/model.log" || { echo "FAIL: no manifest in the request"; exit 1; }
python3 - "$board" <<'PY'
import json, sys
board = json.load(open(sys.argv[1]))["board"]
shapes = {s["id"]: s for s in board["shapes"]}
assert 1 in shapes and 2 in shapes, sorted(shapes)
# The same two elements, not a redrawn pair: ids survive, and their boxes moved.
assert shapes[1]["from"] != [120.0, 220.0], "shape 1 did not move"
assert shapes[2]["from"] != [420.0, 220.0], "shape 2 did not move"
assert len(board["shapes"]) == 3, f"the patch added or removed shapes: {len(board['shapes'])}"
# The line still binds both ends to the same ids, and followed them.
line = shapes[3]
assert line["attach"][0]["shape"] == 1 and line["attach"][1]["shape"] == 2, line["attach"]
PY
grep -q "rearranged 2 element(s) in place" "$work/daemon.log" \
    || { echo "FAIL: the commit was not logged"; tail -6 "$work/daemon.log"; exit 1; }
echo "PASS: a selection-scope answer moved the selection in place"
