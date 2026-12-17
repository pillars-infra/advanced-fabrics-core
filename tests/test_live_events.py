import json
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def test_live_export():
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
        result = subprocess.run(
            [
                sys.executable,
                str(script),
                "--cluster",
                "site-a",
                "--otlp-logs",
                base + "/v1/logs",
                "--vm-import",
                base + "/api/v1/import/prometheus",
            ],
            input="\n".join(map(json.dumps, records)),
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
    assert [json.loads(x["body"]["stringValue"])["kind"] for x in logs] == [
        "flow",
        "packet",
        "loss",
    ]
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
