# Advanced Fabric

Advanced Fabric is a Helm-packaged control and observation layer for Cilium
native routing, FRR spine/leaf fabrics, service VIPs and policy-driven network
economics.

Public defaults are safe: runtime components disabled until explicitly enabled,
observe-only mode, no node inventory or credentials, no topology-authority
mutations, and weighted ECMP disabled.

The optional Headlamp plugin presents live per-node datapath mode, tunnel
interfaces, FRR/BGP/BFD health and kernel ECMP routes. Enable it with
`headlampPlugin.enabled=true` when Headlamp uses a shared plugins PVC.

## Install

```sh
helm upgrade --install re8ch-network-fabric \
  oci://ghcr.io/advanced-fabrics/charts/advanced-fabric \
  --version 0.18.0 \
  --namespace advanced-fabric --create-namespace
```

Provide deployment-specific nodes and quotas through a private values file.
See [`examples/inventory.example.yaml`](examples/inventory.example.yaml).

## Virtual Ingress compatibility

`advancedFabric.virtualIngress.enabled=true` installs the opt-in
`advanced-fabric` IngressClass. Its compatibility controller converts only
Ingress objects that explicitly select that class into same-namespace,
owner-referenced HTTPRoutes attached to the configured Cilium Gateway. Request
traffic goes directly from the Gateway to the declared Service; the chart does
not run a Traefik-compatible proxy.

The supported migration surface is deliberately narrow: host rules, Prefix or
Exact paths, and numeric Service ports. Common Traefik entrypoint and TLS flags
are accepted as migration metadata. Middleware annotations, hostless/default
backends, named ports and `ImplementationSpecific` paths are rejected and
reported on the Ingress annotation
`networking.advfab.org/virtual-ingress-status`. An Ingress becomes `Ready` only
after the Gateway reports both `Accepted=True` and `ResolvedRefs=True` for its
generated HTTPRoute.

Controller identity migrations are safe and idempotent: an existing generated
HTTPRoute may be adopted without deletion only when its controller owner
reference matches the exact source Ingress name and UID. A route with no owner,
another resource owner, or a stale Ingress UID remains rejected.

The stateless compatibility controller exposes replica, disruption-budget,
node-selector, affinity, toleration, and topology-spread values. Multiple
replicas reconcile the same deterministic desired route and can be separated
across independent failure domains without changing request routing.

## RouterOS eBGP boundary

`RouterOSNode.networking.advfab.org/v1alpha2` models RouterOS as an acceleration
boundary rather than a default-route authority. Cluster peers import into a
dedicated FIB, public VIPs have an explicit high-distance LAN fallback, and
protected infrastructure prefixes are rejected before a transaction is
accepted. The controller is observe-first and publishes the exact SHA-256
transaction checksum. `GuardedApply` remains release-gated; installing the
chart cannot mutate RouterOS.

The intended rollout creates fallback routes and shadow policy before moving a
peer. Keep the physical WAN default route and operator workstation path outside
the transaction, and abort when either the router-local or external continuity
probe fails.

## Control-plane API observation

`advancedFabric.controlPlaneApi` models a fixed K3s registration `/32` in the
accelerated host/FRR domain. Eligible nodes probe their local kube-apiserver
`/readyz`; the controller publishes eligibility and node readiness in desired
state and CR status. Guarded apply requires a checksum-bound per-node
transaction. `guardedNodes` limits VIP ownership during canary rollout;
`nodeOperations` may declare `sourceIdentityPreserveRules` before
`sourceIdentityRules`. Each preserve rule matches an originating CIDR,
destination CIDR, and optional protocol/port, then returns before local-source
SNAT. Use it for relayed etcd peer traffic whose TLS certificate must retain
the source node identity.

`nodeOperations` declares only exact fallback routes, WireGuard interfaces,
FRR export prefix lists, routing-policy rules and source-identity rules.
Routing-policy rules let a node keep long-lived control-plane flows on a stable
routing table ahead of broader ECMP policy. Each rule owns its declared Linux
rule priority and requires a destination CIDR, TCP or UDP protocol, destination
port (or range), and lookup table; removed rules are reconciled from persistent
agent state. Source-identity rules preserve
the node-owned accelerated address through an encrypted underlay, so mutual TLS
peers do not observe a WireGuard transport address. The agent authenticates the local `/readyz` check and
withdraws BGP before removing the loopback address.

Only an exact address inside `10.250.0.0/24` is accepted. Kubernetes Service
VIP space, Node InternalIP space and Pod CIDRs remain under their existing
authorities.

## Network and DNS conformance

Optional network-quality probes build a directed host/pod matrix from every
node to every Cilium health host and endpoint address, and run UDP/TCP DNS
synthetics from both network namespaces. Missing or stale cells fail closed and
publish `NetworkConformanceReady` and `DNSQualityReady` conditions. See the
[cluster network quality standard](../../docs/network-quality-standard.md) for
the metric contract, thresholds, diagnostic interpretation and retention rules.

`advancedFabric.dns.enabled=true` deploys the Advanced Fabric authoritative DNS
provider. It watches Services and EndpointSlices directly and answers ClusterIP,
ExternalName, headless endpoint and named-port SRV records for `cluster.local`.
The same in-memory index serves UDP/TCP 53 and RFC 8484 DoH. It does not mount,
read or require any K3s CoreDNS resource.
Private or delegated zones use the explicit `dns.conditionalForwarders` map;
they are chart values rather than imported legacy server fragments.

### DNS migration and rollback

1. Install with `migration.phase=shadow`, leaving the existing kubelet
   `clusterDNS` unchanged. Run `helm test` and compare UDP, TCP and DoH answers,
   including ClusterIP, headless and SRV fixtures.
2. Reserve the immutable Service IP, set `migration.phase=active`, and change
   every K3s server and agent to `cluster-dns=10.43.65.40`. Restart nodes in
   bounded failure-domain batches only after the new Deployment is Available.
3. Remove the legacy DNS Deployment and configuration objects after all newly
   created Pods contain `nameserver 10.43.65.40` and the conformance gate is
   green. Historical objects are not part of the runtime or rollback contract.
4. To roll back, first restore the previous kubelet `clusterDNS` target, restart
   kubelets in bounded batches, set `migration.phase=rollback`, and then use the
   Helm release rollback. Never delete the fixed-IP Service while clients still
   reference it.

The Deployment uses initial API-sync startup/readiness gates, a 30-second watch
freshness gate, `maxUnavailable=0`, topology spreading and a PDB. This keeps
upgrades and scaling independent of historical DNS objects.

## Development

`advancedFabric.serviceTrafficWindow.resources` sets the node-local Hubble
collector's requests and limits; it is chart-only and is omitted from the
AdvancedFabric CR. The collector streams events into constant-count state,
preserving the flow-event/HTTP-request dimensions. Only observed ingress HTTP
`REQUEST` events count as requests; responses and samples do not. This is not
total business QPS. Parse errors, reported event loss, unknown event types and
incomplete follow windows do not refresh the previous observation.
Defaults reserve 100m CPU/128 MiB and allow two CPUs/1 GiB for the client, parser
and individual events. These are capacity estimates; verify actual memory,
restart counts and observation freshness after rollout. No event cap, sampling
or route mutation is introduced.

```sh
helm lint charts/advanced-fabric
helm template test charts/advanced-fabric >/dev/null
```

### Continuous node notifications

Enable advancedFabric.enabled and advancedFabric.liveEvents.enabled only on
installations whose nodes provide the Cilium monitor socket at
/run/cilium/monitor1_2.sock. Supply liveEvents.cluster and one or both full
HTTPS URLs (or token-free in-cluster HTTP Service URLs) in liveEvents.otlpLogs and liveEvents.vmImport. Use liveEvents.tokenSecret
for an existing Secret with OTLP_TOKEN and/or VM_TOKEN keys. The node's DNS
must resolve the selected destinations.

A monitor sidecar reads trace/drop notifications. An in-memory FIFO carries
them to the metadata exporter. Only statistics and normalized observations go
to the configured receivers. Restart the node Pod if the host replaces the
monitor socket inode. Consult docs/live-events.md for aggregation, CPU loss
notices and counter reset behavior.
