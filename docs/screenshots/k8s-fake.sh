#!/bin/bash
# A stand-in Kubernetes API server, for the /k8snodes screenshot: it serves
# the nodes of an imaginary GPU cluster over plain HTTP, so the window has
# something to read without a cluster. `python3 k8s-fake.py <port>`.
set -euo pipefail
port=${1:-8899}
dir=$(cd "$(dirname "$0")" && pwd)

python3 - "$port" "$dir/nodes-fixture.json" <<'EOF'
import http.server, json, sys, threading

port, fixture = int(sys.argv[1]), sys.argv[2]
with open(fixture) as f:
    nodes = json.dumps(json.load(f)).encode()

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        # kube-rs lists with a trailing '?' or a limit pair; the real API server
        # tolerates any query, so the stand-in matches on the bare path.
        path = self.path.split("?")[0]
        if path == "/api/v1/nodes":
            body, type_ = nodes, "application/json"
        elif path == "/version":
            body, type_ = json.dumps({"major": "1", "minor": "31"}).encode(), "application/json"
        else:
            self.send_response(404); self.end_headers(); return
        self.send_response(200)
        self.send_header("Content-Type", type_)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *args): pass

http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
EOF
