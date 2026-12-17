"""Stream Hubble JSON lines and packet metadata to OTLP logs and VM metrics."""

import argparse
import collections
import ipaddress
import json
import os
import queue
import threading
import re
import sys
import time
import urllib.parse
import urllib.request


def monitor_event(line, cluster, node, received):
    base = dict(
        cluster=cluster,
        node=node,
        observer="cilium-monitor",
        receivedUnixNano=str(received),
    )
    loss = re.fullmatch(r"CPU (\d+): Lost (\d+) events", line.strip())
    if loss:
        return dict(base, kind="loss", cpu=int(loss[1]), count=int(loss[2]))
    record = json.loads(line)
    if not isinstance(record, dict) or record.get("type") not in ("trace", "drop"):
        raise ValueError("expected a monitor trace or drop")
    length = record.get("bytes")
    if type(length) is not int or length < 0:
        raise ValueError("invalid packet length")
    out = dict(base, kind="packet", notification=record["type"], length=length)
    for key in (
        "observationPoint",
        "reason",
        "state",
        "srcLabel",
        "dstLabel",
        "dstID",
        "source",
        "mark",
        "ifindex",
        "Ifindex",
    ):
        value = record.get(key)
        if isinstance(value, (str, int)):
            out["interface" if key.lower() == "ifindex" else key] = value
    # Cilium may omit summary on truncated notifications. Do not infer missing fields.
    summary = record.get("summary") or {}
    if not isinstance(summary, dict):
        raise ValueError("invalid monitor summary")
    for key in ("src", "dst"):
        address = summary.get("l3", {}).get(key)
        if address:
            out[key] = str(ipaddress.ip_address(address))
        port = summary.get("l4", {}).get(key)
        if port is not None and str(port).isdigit() and 0 <= int(port) <= 65535:
            out[key + "Port"] = int(port)
    for proto in ("tcp", "udp", "sctp", "icmpv4", "icmpv6"):
        if summary.get(proto):
            out["protocol"] = proto.upper()
            break
    if isinstance(summary.get("tcp"), str):
        flags = re.findall(
            r"\b(FIN|SYN|RST|PSH|ACK|URG|ECE|CWR|NS)=(true|false)\b", summary["tcp"]
        )
        if flags:
            out["tcpFlags"] = {k: v == "true" for k, v in flags}
    return out


def event(record, cluster):
    if not isinstance(record, dict):
        raise ValueError("expected an observation object")
    if "lostEvents" in record:
        record = {"lost_events": record["lostEvents"]}
    if "lost_events" in record:
        return dict(
            cluster=cluster,
            kind="loss",
            count=int(
                record["lost_events"].get(
                    "num_events_lost", record["lost_events"].get("numEventsLost")
                )
            ),
        )
    if "packet" in record:
        p = record["packet"]
        fields = (
            "time",
            "node",
            "src",
            "dst",
            "protocol",
            "srcPort",
            "dstPort",
            "length",
            "tcpFlags",
            "interface",
            "direction",
        )
        if not all(k in p for k in ("time", "src", "dst", "protocol", "length")):
            raise ValueError("missing packet metadata")
        return dict(
            cluster=cluster, kind="packet", **{k: p[k] for k in fields if k in p}
        )
    flow = record.get("flow", record)
    if not isinstance(flow, dict):
        raise ValueError("invalid flow")
    for key in (
        "node_name",
        "drop_reason_desc",
        "traffic_direction",
        "trace_observation_point",
        "is_reply",
        "trace_context",
    ):
        camel = re.sub("_([a-z])", lambda m: m.group(1).upper(), key)
        if camel in flow:
            flow[key] = flow[camel]
    ip = flow.get("IP", flow.get("ip", {}))
    if not flow.get("time") or not flow.get("verdict"):
        raise ValueError("not a flow")
    l4 = flow.get("l4", {})
    proto = next(iter(l4), "unknown")
    transport = l4.get(proto, {})
    result = dict(
        cluster=cluster,
        kind="flow",
        time=flow["time"],
        protocol=proto,
        src=ip.get("source"),
        dst=ip.get("destination"),
        srcPort=transport.get("source_port", transport.get("sourcePort")),
        dstPort=transport.get("destination_port", transport.get("destinationPort")),
        tcpFlags=transport.get("flags"),
    )
    for key in (
        "uuid",
        "node_name",
        "verdict",
        "drop_reason_desc",
        "traffic_direction",
        "trace_observation_point",
        "is_reply",
        "trace_context",
    ):
        if key in flow:
            result[key] = flow[key]
    for side in ("source", "destination"):
        endpoint = flow.get(side, {})
        if "podName" in endpoint:
            endpoint["pod_name"] = endpoint["podName"]
        result[side] = {
            k: endpoint[k]
            for k in ("namespace", "pod_name", "identity")
            if k in endpoint
        }
    http = flow.get("l7", {}).get("http", {})
    result["http"] = {k: http[k] for k in ("method", "code", "protocol") if k in http}
    return {k: v for k, v in result.items() if v is not None}


def payloads(events, totals, node):
    logs, counts = [], collections.Counter()
    for e in events:
        cluster = e["cluster"]
        logs.append(
            {
                "observedTimeUnixNano": e.get("receivedUnixNano", str(time.time_ns())),
                "attributes": [
                    {"key": "pillars." + key, "value": {"stringValue": str(e[key])}}
                    for key in (
                        "kind",
                        "verdict",
                        "protocol",
                        "uuid",
                        "node_name",
                        "node",
                        "notification",
                        "observationPoint",
                        "trace_observation_point",
                    )
                    if key in e
                ],
                "body": {"stringValue": json.dumps(e, separators=(",", ":"))},
            }
        )
        counts[e["kind"]] += e.get("count", 1)
    resource = {
        "attributes": [{"key": "k8s.cluster.name", "value": {"stringValue": cluster}}]
    }
    logs = {
        "resourceLogs": [{"resource": resource, "scopeLogs": [{"logRecords": logs}]}]
    }
    totals.update(counts)
    labels = f'cluster="{cluster}",node="{node}"'
    metrics = "".join(
        f'pillars_network_batch_events{{{labels},kind="{k}"}} {v}\n'
        for k, v in counts.items()
    )
    # Cumulative series survive coincident sample timestamps and missed batches.
    metrics += "".join(
        f'pillars_network_events_total{{{labels},kind="{k}"}} {v}\n'
        for k, v in totals.items()
    )
    return json.dumps(logs).encode(), metrics.encode()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def post(url, body, mime, token_env):
    parsed = urllib.parse.urlsplit(url)
    local_service = re.fullmatch(
        r"[a-z0-9-]+[.][a-z0-9-]+[.]svc(?:[.]cluster[.]local)?", parsed.hostname or ""
    )
    if parsed.username is not None or parsed.password is not None:
        raise ValueError("credentials must use secret references")
    if parsed.scheme != "https" and not (
        parsed.scheme == "http"
        and (
            parsed.hostname in ("127.0.0.1", "localhost", "::1")
            or (local_service and not os.getenv(token_env))
        )
    ):
        raise ValueError("use HTTPS, loopback or a token-free cluster Service")
    headers = {"Content-Type": mime}
    if os.getenv(token_env):
        headers["Authorization"] = "Bearer " + os.environ[token_env]
    request = urllib.request.Request(url, data=body, headers=headers)
    with urllib.request.build_opener(
        NoRedirect,
        urllib.request.ProxyHandler({})
        if local_service
        else urllib.request.ProxyHandler(),
    ).open(request, timeout=5) as response:
        if mime == "application/json":
            response_body = json.loads(response.read() or b"{}")
            if int(
                response_body.get("partialSuccess", {}).get("rejectedLogRecords", 0)
            ):
                raise ValueError("collector rejected records")


def batches(stream, args):
    pending = queue.Queue(maxsize=1024)

    def read():
        try:
            for line in stream:
                received = time.time_ns()
                try:
                    if args.cilium_monitor_node:
                        item = monitor_event(
                            line, args.cluster, args.cilium_monitor_node, received
                        )
                    else:
                        item = event(json.loads(line), args.cluster)
                except (KeyError, TypeError, ValueError, AttributeError, OverflowError):
                    item = False
                pending.put(item)
        except (OSError, UnicodeError):
            pending.put(False)
        finally:
            pending.put(None)

    threading.Thread(target=read, daemon=True).start()
    while True:
        first = pending.get()
        if first is None:
            return
        batch = [first]
        until = time.monotonic() + 0.2
        while len(batch) < 512:
            try:
                line = pending.get(timeout=max(0, until - time.monotonic()))
            except queue.Empty:
                break
            if line is None:
                yield batch
                return
            batch.append(line)
        yield batch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cluster", required=True)
    parser.add_argument(
        "--cilium-monitor-node",
        help="read Cilium monitor trace/drop lines from this node",
    )
    parser.add_argument("--otlp-logs")
    parser.add_argument("--vm-import")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-zA-Z0-9._-]{1,128}", args.cluster):
        parser.error("invalid cluster")
    if args.cilium_monitor_node is not None and not re.fullmatch(
        r"[a-zA-Z0-9._-]{1,253}", args.cilium_monitor_node
    ):
        parser.error("invalid monitor node")
    totals = collections.Counter()
    failed = 0
    for batch in batches(sys.stdin, args):
        events = []
        for item in batch:
            if item is False:
                print("invalid observation", file=sys.stderr)
                failed += 1
                continue
            print(json.dumps(item), flush=True)
            events.append(item)
        if not events:
            continue
        logs, metrics = payloads(events, totals, args.cilium_monitor_node or "")
        for url, data, mime, env in (
            (args.otlp_logs, logs, "application/json", "OTLP_TOKEN"),
            (args.vm_import, metrics, "text/plain", "VM_TOKEN"),
        ):
            if url:
                for attempt in range(3):
                    try:
                        post(url, data, mime, env)
                        break
                    except OSError:
                        time.sleep(0.1 * (2**attempt))
                    except ValueError:
                        failed += 1
                        print("invalid endpoint or rejected export", file=sys.stderr)
                        break
                else:
                    print(f"{env} sink failed", file=sys.stderr)
                    failed += 1
    return int(failed > 0)


if __name__ == "__main__":
    sys.exit(main())
