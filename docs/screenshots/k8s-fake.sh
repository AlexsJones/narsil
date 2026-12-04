#!/bin/bash
# A stand-in Kubernetes API server, for the /kubenodes screenshot: it serves
# an imaginary GPU cluster over plain HTTP — its nodes, the pods on them, a
# metrics server and each node's DCGM exporter — so the window has something
# to read, in colour, without a cluster. `k8s-fake.sh <port>`.
set -euo pipefail
port=${1:-8899}
dir=$(cd "$(dirname "$0")" && pwd)

exec python3 - "$port" "$dir/nodes-fixture.json" <<'EOF'
import http.server, json, random, sys

port, fixture = int(sys.argv[1]), sys.argv[2]
with open(fixture) as f:
    nodes = json.load(f)

# The same picture every run.
rng = random.Random(7)
born = "2026-11-20T09:00:00Z"
workloads = ["llama-train", "vllm-serve", "embed-batch", "eval-sweep", "finetune-lora"]

def pod(ns, name, node, gpus=0, cpu="2", mem="8Gi", phase="Running", ports=None, reason=None, message=None):
    req = {"cpu": cpu, "memory": mem}
    if gpus:
        req["nvidia.com/gpu"] = str(gpus)
    c = {"name": name.split("-")[0], "image": f"registry.example/{ns}/{name.split('-')[0]}:1.4",
         "resources": {"requests": req, "limits": dict(req)}}
    if ports:
        c["ports"] = ports
    status = {"phase": phase, "startTime": born, "qosClass": "Guaranteed"}
    if phase == "Running":
        status["conditions"] = [{"type": "Ready", "status": "True"}]
        status["containerStatuses"] = [{"name": c["name"], "image": c["image"], "imageID": "", "ready": True,
                                        "restartCount": 0, "state": {"running": {"startedAt": born}}}]
    else:
        status["conditions"] = [{"type": "PodScheduled", "status": "False", "reason": reason, "message": message}]
    spec = {"containers": [c]}
    if node:
        spec["nodeName"] = node
    return {"metadata": {"name": name, "namespace": ns, "uid": name, "creationTimestamp": born},
            "spec": spec, "status": status}

pods, util = [], {}
for n in nodes["items"]:
    name = n["metadata"]["name"]
    count = int(n["status"].get("capacity", {}).get("nvidia.com/gpu", "0"))
    if not count:
        pods.append(pod("kube-system", f"coredns-{name[-2:]}", name, cpu="100m", mem="70Mi"))
        continue
    pods.append(pod("kube-system", f"nvidia-dcgm-exporter-{name[-2:]}", name, cpu="100m", mem="128Mi",
                    ports=[{"name": "metrics", "containerPort": 9400}]))
    # Hand the GPUs out to jobs of one to eight, leaving some free.
    held, gpus = 0, []
    while held < count:
        size = rng.choice([1, 2, 4, 8])
        if held + size > count or rng.random() < 0.15:
            break
        w = rng.choice(workloads)
        load = rng.choice([3, 18, 42, 55, 71, 88, 97, 99])
        p = f"{w}-{rng.randrange(16**5):05x}"
        pods.append(pod("ml", p, name, gpus=size, cpu="16", mem="128Gi"))
        gpus += [(load + rng.randint(-3, 3), "ml", p)] * size
        held += size
    gpus += [(0, None, None)] * (count - held)
    util[name] = gpus
pods.append(pod("ml", "llama-train-big", None, gpus=16, phase="Pending", reason="Unschedulable",
                message="0/15 nodes are available: 13 Insufficient nvidia.com/gpu, 2 node(s) didn't match Pod's node affinity."))

def dcgm(node):
    out = []
    for i, (u, ns, p) in enumerate(util.get(node, [])):
        u = max(0, min(100, u))
        labels = f'gpu="{i}",UUID="GPU-{node}-{i}",modelName="NVIDIA B300",Hostname="{node}"'
        if p:
            labels += f',namespace="{ns}",pod="{p}",container="{p.split("-")[0]}"'
        used = int(270000 * (0.2 + 0.8 * u / 100)) if p else 0
        out += [f"DCGM_FI_DEV_GPU_UTIL{{{labels}}} {u}",
                f"DCGM_FI_DEV_FB_USED{{{labels}}} {used}",
                f"DCGM_FI_DEV_FB_FREE{{{labels}}} {276000 - used}",
                f"DCGM_FI_DEV_GPU_TEMP{{{labels}}} {38 + u * 0.4:.0f}",
                f"DCGM_FI_DEV_POWER_USAGE{{{labels}}} {180 + u * 9:.1f}"]
    return ("\n".join(out) + "\n").encode()

def usage(n):
    cpu = n["status"].get("allocatable", n["status"].get("capacity", {})).get("cpu", "8")
    cpus = int(cpu[:-1]) / 1000 if cpu.endswith("m") else int(cpu)
    busy = sum(u for u, _, _ in util.get(n["metadata"]["name"], [])) / max(1, len(util.get(n["metadata"]["name"], [])) * 100)
    return {"cpu": f"{int(cpus * 1000 * (0.08 + 0.6 * busy))}m", "memory": f"{int(200 + 900 * busy)}Gi"}

def listing(kind, items):
    return {"kind": kind, "apiVersion": "v1", "metadata": {"resourceVersion": "1"}, "items": items}

routes = {
    "/api/v1/nodes": lambda: listing("NodeList", nodes["items"]),
    "/api/v1/pods": lambda: listing("PodList", pods),
    "/api/v1/events": lambda: listing("EventList", []),
    "/version": lambda: {"major": "1", "minor": "31"},
    "/apis/metrics.k8s.io/v1beta1/nodes": lambda: {"kind": "NodeMetricsList", "apiVersion": "metrics.k8s.io/v1beta1", "metadata": {},
        "items": [{"metadata": {"name": n["metadata"]["name"]}, "timestamp": born, "window": "10s", "usage": usage(n)} for n in nodes["items"]]},
    "/apis/metrics.k8s.io/v1beta1/pods": lambda: {"kind": "PodMetricsList", "apiVersion": "metrics.k8s.io/v1beta1", "metadata": {}, "items": []},
}

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        # kube-rs lists with a query; the stand-in matches on the bare path.
        path = self.path.split("?")[0]
        if path in routes:
            body, type_ = json.dumps(routes[path]()).encode(), "application/json"
        elif path.startswith("/api/v1/namespaces/kube-system/pods/nvidia-dcgm-exporter-") and path.endswith("/proxy/metrics"):
            suffix = path.split("nvidia-dcgm-exporter-")[1].split(":")[0]
            node = next((n["metadata"]["name"] for n in nodes["items"] if n["metadata"]["name"].endswith("-" + suffix) and n["metadata"]["name"] in util), None)
            body, type_ = dcgm(node), "text/plain; version=0.0.4"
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
