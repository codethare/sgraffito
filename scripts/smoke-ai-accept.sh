#!/usr/bin/env bash
# End-to-end: an AI answer waits for Accept, Discard leaves the board alone, and a board edit while an
# answer is pending makes it stale so Accept refuses it (ADR 0013).
#
# Usage: scripts/smoke-ai-accept.sh [path to the binary]
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --quiet || { echo "FAIL: build"; exit 1; }
cargo build --example vinject --quiet || { echo "FAIL: vinject"; exit 1; }
bin=$(realpath "${1:-target/debug/sgraffito}")
vinject=$(realpath target/debug/examples/vinject)
port=18787
work=$(mktemp -d /tmp/sgraffito-accept.XXXXXX)
pids=()
cleanup() { for p in "${pids[@]+"${pids[@]}"}"; do kill "$p" 2>/dev/null || true; done; wait 2>/dev/null || true; }
if [ -n "${KEEP:-}" ]; then
    echo "work=$work"
else
    trap cleanup EXIT
fi
export XDG_RUNTIME_DIR="$work/rt"
export XDG_DATA_HOME="$work/data"
export XDG_CONFIG_HOME="$work/config"
unset WAYLAND_DISPLAY
export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_LIBINPUT_NO_DEVICES=1
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME/sgraffito" "$XDG_CONFIG_HOME/sgraffito"
chmod 700 "$XDG_RUNTIME_DIR"

cat > "$work/model.py" <<'PY'
import http.server, json, socketserver, os
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get('content-length', 0))
        self.rfile.read(n)
        self.send_response(200)
        self.send_header('content-type', 'text/event-stream')
        self.end_headers()
        answer = 'Here is the map.\n```mermaid\nmindmap\n  root((Robot))\n    Sensors\n```\n'
        for piece in [answer[i:i+16] for i in range(0, len(answer), 16)]:
            self.wfile.write(f"data: {json.dumps({'choices':[{'delta':{'content':piece}}]})}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()
        sys.stderr.write("REQUEST\n")
        sys.stderr.flush()
    def log_message(self, *a):
        pass
socketserver.TCPServer.allow_reuse_address = True
with socketserver.TCPServer(("127.0.0.1", int(os.environ.get('PORT', '18787'))), H) as s:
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
[ -n "$sock" ] || { echo "FAIL: sway did not start"; exit 1; }
export WAYLAND_DISPLAY="$sock"

board="$XDG_DATA_HOME/sgraffito/boards/Board 1.json"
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

count_shapes() {
    python3 - "$board" <<'PY'
import json, os, sys
path = sys.argv[1]
if not os.path.exists(path):
    print(0)
else:
    print(len(json.load(open(path))["board"]["shapes"]))
PY
}

# 1. Send a prompt: the answer is Pending, so the board still holds nothing.
"$vinject" "$layout" seq <<VINJECT
key i
sleep 400
key m
key a
key p
sleep 150
key Return
VINJECT
sleep 1.6
[ "$(count_shapes)" = "0" ] || { echo "FAIL: the pending answer changed the board"; exit 1; }

# 2. `Esc` discards the pending answer and keeps the panel open: a second prompt sent by typing
#    reaches the model, and still nothing is committed until `Ctrl+Enter`.
"$vinject" "$layout" seq <<VINJECT
key Escape
sleep 300
key s
key e
key c
key o
key n
key d
sleep 150
key Return
VINJECT
sleep 1.6
[ "$(count_shapes)" = "0" ] || { echo "FAIL: the second pending answer changed the board"; exit 1; }
grep -q "pending answer discarded" "$work/daemon.log" || { echo "FAIL: Discard was not logged"; exit 1; }

"$vinject" "$layout" key ctrl+Return
sleep 1.6
[ "$(count_shapes)" -ge 2 ] || { echo "FAIL: Accept did not commit the diagram"; exit 1; }
# A view switch is a Pending reply too: `Ctrl+L` redraws the preview but writes nothing to the board
# until it is accepted; the next typed prompt drops it and sends on.
cp "$board" "$work/accepted.json"
"$vinject" "$layout" key ctrl+l
sleep 1.4
cmp -s "$board" "$work/accepted.json" || { echo "FAIL: a view switch committed without Accept"; exit 1; }
grep -q "view switched to .* without asking the model" "$work/daemon.log" || {
    echo "FAIL: the view switch was not logged"
    tail -10 "$work/daemon.log"
    exit 1
}

# 3. A third answer is made stale by drawing on the canvas while it waits; Accept refuses it and the
#    board keeps only the stroke, never the stale diagram.
"$vinject" "$layout" seq <<VINJECT
key t
key h
key i
key r
key d
sleep 150
key Return
VINJECT
sleep 1.6
before=$(count_shapes)
"$vinject" "$layout" seq <<VINJECT
click 250 400
sleep 200
key p
sleep 100
drag 200 300 300 360 10
sleep 300
VINJECT
sleep 1.6
"$vinject" "$layout" key ctrl+Return
sleep 0.8
after=$(count_shapes)
[ "$before" = "$after" ] || { echo "FAIL: the stale answer changed the board ($before -> $after shapes)"; exit 1; }
grep -q "board changed before it was accepted" "$work/daemon.log" || {
    echo "FAIL: the stale refusal was not logged"
    tail -20 "$work/daemon.log"
    exit 1
}
echo "PASS: pending answers wait for Accept, Discard keeps the board, and a changed board stales the answer"
