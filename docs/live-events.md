# Live event export

Run one exporter per installation. Supply authorized Hubble JSON lines on
stdin. The exporter also accepts a node observer's JSON metadata envelope
with a packet object containing time, src, dst, length and protocol.
Packet metadata must come from an independent packet observer. A Hubble
flow cannot establish the number or details of individual packets.

```sh
hubble observe --follow --output json |
  python3 scripts/live_events.py --cluster "$INSTALLATION" \
  --otlp-logs "$LOGS_URL" --vm-import "$METRICS_URL"
```

Use full OTLP HTTP JSON logs and VictoriaMetrics Prometheus import URLs
(typically /v1/logs and /api/v1/import/prometheus). Either sink is optional.
Use separate OTLP_TOKEN and VM_TOKEN bearer credentials supplied by the
installation. Standard output contains live JSON lines including endpoint
metadata and must stay inside the customer's observation boundary.

Use pillars_network_events_total per cluster, node and kind for cumulative
counts. A loss notification contributes the number of lost events. The
process counter resets on restart. Run a single writer per label set. The
pillars_network_batch_events gauge describes one batch only. Neither series
counts unique packets across observation points. Use logs for individual events. Batches flush at 512 events
or 200 ms. A full queue blocks input. Transport errors retry twice and can
duplicate records. A failed batch is reported on stderr and causes a nonzero
exit at EOF. There is no persistent spool or guarantee of lossless collection.

## Live Cilium packet notifications

Feed the existing authorized node observer's Cilium monitor JSON stream
(trace and drop notifications only) to a separate process per node:

```sh
python3 scripts/live_events.py --cluster "$INSTALLATION" --cilium-monitor-node "$NODE" \
  --otlp-logs "$LOGS_URL" --vm-import "$METRICS_URL" < "$MONITOR_PIPE"
```

The input contract follows Cilium 1.18.4
[trace](https://github.com/cilium/cilium/blob/v1.18.4/pkg/monitor/datapath_trace.go),
[drop](https://github.com/cilium/cilium/blob/v1.18.4/pkg/monitor/datapath_drop.go)
and [loss notices](https://github.com/cilium/cilium/blob/v1.18.4/pkg/monitor/format/format.go).
The adapter does not attach kernel programs or open node sockets. It projects
metadata before queueing. It omits free-form packet dissection, reports the
original length and uses receipt time, not a kernel timestamp. Missing headers
remain absent. TCP flags are optional and depend on the dissection format.

A packet can generate multiple notifications at different observation points.
Aggregation, rate limits and lost events can also leave gaps. The loss metric
counts reported events, not missing packets. A trace notification cannot prove
end-to-end delivery. Supervise the producer independently and treat EOF as the
end of the observation interval. Do not interpret silence as zero traffic.
