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

The VM series reports events per batch by kind, including explicit loss
notifications. Use logs for individual events. Batches flush at 512 events
or 200 ms. A full queue blocks input. Transport errors retry twice and can
duplicate records. A failed batch is reported on stderr and causes a nonzero
exit at EOF. There is no persistent spool or guarantee of lossless collection.
