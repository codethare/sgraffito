#!/usr/bin/env bash
# End-to-end: an answer keeps arriving after the panel is closed, changes nothing while nobody is
# looking, and is drawn and committed when its conversation is opened. Against a fake endpoint, on
# headless sway.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet || { echo "FAIL: build"; exit 1; }
cargo build --example vinject --quiet || { echo "FAIL: vinject"; exit 1; }
bin=$(realpath target/debug/sgraffito)
vinject=$(realpath target/debug/examples/vinject)
port=18779
work=$(mktemp -d /tmp/sgraffito-background.XXXXXX)
pids=()
cleanup() { for p in "${pids[@]+"${pids[@]}"}"; do kill "$p" 2>/dev/null || true; done; wait 2>/dev/null || true; }
if [ -n "${KEEP:-}" ]; then :; else trap cleanup EXIT; fi
export XDG_RUNTIME_DIR="$work/rt"
export XDG_DATA_HOME="$work/data"
export XDG_CONFIG_HOME="$work/config"
unset WAYLAND_DISPLAY
export WLR_BACKENDS=headless
export WLR_HEADLESS_OUTPUTS=1
export WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME/sgraffito" "$XDG_CONFIG_HOME/sgraffito"
chmod 700 "$XDG_RUNTIME_DIR"

# --- the fake model: a small mind map, streamed slowly enough to close the panel mid-answer ---------
cat > "$work/model.py" <<'PY'
import http.server, json, socketserver, os, time
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('content-length', 0))
        self.rfile.read(n)
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        answer = '```mermaid\nmindmap\n  root((Robot))\n    Sensors\n    Wheels\n```\n'
        for piece in [answer[i:i + 12] for i in range(0, len(answer), 12)]:
            chunk = {"choices": [{"delta": {"content": piece}}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.flush()
            time.sleep(0.25)
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()
    def log_message(self, *a):
        pass
socketserver.TCPServer.allow_reuse_address = True
with socketserver.TCPServer(("127.0.0.1", int(os.environ.get('PORT', '18779'))), H) as s:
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

board="$XDG_DATA_HOME/sgraffito/boards/Board 1.json"
mkdir -p "$(dirname "$board")"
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

# Open the panel, type a prompt, send, then close the panel while the answer is still arriving.
"$vinject" "$layout" seq <<VINJECT
key i
sleep 400
key g
key o
sleep 200
key Return
sleep 700
key Escape
VINJECT
sleep 0.3

grep -q "AI panel closed" "$work/daemon.log" || { echo "FAIL: the panel did not close"; tail -8 "$work/daemon.log"; exit 1; }
grep -q "stopped" "$work/daemon.log" && { echo "FAIL: closing the panel cancelled the request"; tail -8 "$work/daemon.log"; exit 1; }

# Wait past the whole stream, then check that the answer arrived in the background and that the board
# was not touched while nobody was looking.
sleep 5
grep -q "the answer finished while its conversation was not on screen" "$work/daemon.log" \
    || { echo "FAIL: the answer did not finish in the background"; tail -10 "$work/daemon.log"; exit 1; }
# The store writes a second after the last change; nothing should have changed at all.
sleep 1.4
if [ -f "$board" ]; then
    python3 - "$board" <<'PY'
import json, sys
board = json.load(open(sys.argv[1]))["board"]
assert board["shapes"] == [], f"a background answer drew on the board: {len(board['shapes'])} shapes"
assert board["texts"] == [], "a background answer wrote text on the board"
PY
fi

# Opening the conversation is what settles it: the diagram is drawn and committed, once.
"$vinject" "$layout" seq <<VINJECT
key i
sleep 1200
VINJECT
sleep 1.4
[ -f "$board" ] || { echo "FAIL: the board was never written"; exit 1; }
python3 - "$board" <<'PY'
import json, sys
board = json.load(open(sys.argv[1]))["board"]
labels = [t["text"] for t in board["texts"]]
assert any("Robot" in label for label in labels), f"the map was not committed on open: {labels}"
assert len(board["shapes"]) > 0, "no shapes after opening"
PY
grep -q "AI panel closed\|AI" "$work/daemon.log" || true
echo "PASS: an answer survives the panel closing and lands when it is read"
