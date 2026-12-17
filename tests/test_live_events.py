import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def test_live_export():
    run_export(False)
    run_export(True)


def run_export(monitor):
    bodies = {}

    class Sink(BaseHTTPRequestHandler):
        def do_POST(self):
            bodies[self.path] = self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"{}")

    with HTTPServer(("127.0.0.1", 0), Sink) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        records = [
            {
                "flow": {
                    "time": "2026-01-01T00:00:00Z",
                    "verdict": "FORWARDED",
                    "l4": {"TCP": {"destination_port": 443}},
                    "l7": {"http": {"code": 200, "url": "private"}},
                }
            },
            {
                "packet": {
                    "time": 123,
                    "src": "a",
                    "dst": "b",
                    "length": 80,
                    "protocol": "TCP",
                    "payload": "private",
                }
            },
            {"lost_events": {"num_events_lost": "4"}},
        ]
        script = Path(__file__).parents[1] / "scripts/live_events.py"
        lines = list(map(json.dumps, records))
        if monitor:
            lines = [
                json.dumps(
                    {"type": "trace", "bytes": 80, "summary": {"udp": "private"}}
                ),
                "CPU 05: Lost 4 events",
            ]
        result = subprocess.run(
            [
                sys.executable,
                str(script),
                "--cluster",
                "site-a",
                *(["--cilium-monitor-node", "node-a"] if monitor else []),
                "--otlp-logs",
                base + "/v1/logs",
                "--vm-import",
                base + "/api/v1/import/prometheus",
            ],
            input="\n".join(lines),
            text=True,
            capture_output=True,
            timeout=10,
        )
        server.shutdown()
    assert result.returncode == 0, result.stderr
    assert "private" not in result.stdout
    logs = json.loads(bodies["/v1/logs"])["resourceLogs"][0]["scopeLogs"][0][
        "logRecords"
    ]
    assert b"private" not in bodies["/v1/logs"]
    expected = ["packet", "loss"] if monitor else ["flow", "packet", "loss"]
    assert [json.loads(x["body"]["stringValue"])["kind"] for x in logs] == expected
    assert b'kind="loss"} 4' in bodies["/api/v1/import/prometheus"]


def test_stream_recovers_after_bad_input():
    script = Path(__file__).parents[1] / "scripts/live_events.py"
    data = 'invalid\n{"time":"now","verdict":"DROPPED","nodeName":"n","l4":{"UDP":{"destinationPort":53}}}\n{"lostEvents":{"numEventsLost":"3"}}\n'
    result = subprocess.run(
        [sys.executable, str(script), "--cluster", "a"],
        input=data,
        text=True,
        capture_output=True,
        timeout=5,
    )
    assert result.returncode == 1
    flow, loss = map(json.loads, result.stdout.splitlines())
    assert flow["node_name"] == "n" and flow["dstPort"] == 53
    assert loss["count"] == 3


def test_monitor_continuous_stream_and_loss():
    import select

    script = Path(__file__).parents[1] / "scripts/live_events.py"
    trace = {
        "type": "trace",
        "observationPoint": "to-endpoint",
        "bytes": 112,
        "ifindex": "eth0",
        "summary": {
            "l3": {"src": "2001:db8::1", "dst": "2001:db8::2"},
            "l4": {"src": "12000", "dst": "443"},
            "tcp": "TCP SYN=true ACK=false private-data",
        },
    }
    with subprocess.Popen(
        [
            sys.executable,
            str(script),
            "--cluster",
            "alpha",
            "--cilium-monitor-node",
            "worker",
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as proc:
        try:
            proc.stdin.write(json.dumps(trace) + "\n")
            proc.stdin.flush()
            assert select.select([proc.stdout], [], [], 3)[0], "no output before EOF"
            line = proc.stdout.readline()
            assert "private-data" not in line
            first = json.loads(line)
            assert first["node"] == "worker" and first["dstPort"] == 443
            assert first["tcpFlags"] == {"SYN": True, "ACK": False}
            drop = {
                "type": "drop",
                "bytes": 65,
                "reason": "Policy denied",
                "Ifindex": 12,
            }
            rest, err = proc.communicate(
                "CPU 07: Lost 12 events\n" + "\n".join([json.dumps(drop)] * 513),
                timeout=8,
            )
        finally:
            if proc.poll() is None:
                proc.kill()
    assert proc.returncode == 0, err
    items = list(map(json.loads, rest.splitlines()))
    assert len(items) == 514
    assert items[0]["count"] == 12 and items[0]["cpu"] == 7
    assert all(i["notification"] == "drop" and "src" not in i for i in items[1:])


def test_cumulative_counts_survive_batch_boundaries():
    from collections import Counter
    import runpy

    payloads = runpy.run_path(
        str(Path(__file__).parents[1] / "scripts/live_events.py")
    )["payloads"]

    counts = Counter()
    packet = {"cluster": "site", "kind": "packet"}
    lost = {"cluster": "site", "kind": "loss", "count": 3}
    payloads([packet] * 512 + [lost], counts, "node-7")
    _, metrics = payloads([packet], counts, "node-7")
    assert (
        b'pillars_network_events_total{cluster="site",node="node-7",kind="packet"} 513'
        in metrics
    )
    assert (
        b'pillars_network_events_total{cluster="site",node="node-7",kind="loss"} 3'
        in metrics
    )
