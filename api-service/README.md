# Native product API candidate

This independently started Rust API and HTTP client do not spawn kubectl or read
kubeconfig. The server directly accesses Kubernetes HTTPS using a rotating scoped
ServiceAccount token file and a trusted CA. The caller uses only the product URL,
product bearer-token file and optional `--ca-file` for a customer CA. Neither side
disables TLS verification or follows redirects. The default bind is loopback; an
external deployment must provide HTTPS termination.

Build with `cargo test --locked && cargo build --locked` in this directory.
The candidate uses Linux amd64 Ubuntu 26.04 native validation; other targets are
not covered by that evidence. Existing stable CLI binaries are unchanged.

Server configuration (file paths contain credentials; values never go in plans):

- PRODUCT_KUBE_URL (HTTPS), PRODUCT_KUBE_CA_FILE, PRODUCT_SA_TOKEN_FILE
- PRODUCT_API_TOKEN_FILE (independent product identity, at least 32 bytes)
- PRODUCT_NAMESPACE and the product-specific owner target configuration
- PRODUCT_LISTEN (loopback default), PRODUCT_PLAN_TTL_SECONDS (default 120)
- PRODUCT_PLAN_CACHE_BYTES (default 8 MiB; capped to 1 KiB–32 MiB)

In a real Deployment use projected ServiceAccount credentials and a separately
mounted product-auth Secret. The host validation harness uses a temporary scoped
TokenRequest identity; it is not a production token-rotation installation. No
container image/release or complete one-command deployment is published here.

The complete operation contract is `../api/openapi.yaml`; its JSON rendering and
offline Scalar assets are embedded in the service. `../api/coverage.json` separates
declared operations, implemented routes, actual business acceptance and unverified
generative/record-replay coverage. Read `../docs/product-api-v1.md` for durable
idempotency, expiry, resource-identity fences and honest convergence states.

The isolated HTTPS adapter fixture in tests is protocol-only. Set
NETWORK_QA_ISOLATED=1, generate a private synthetic CA and supply its cert/key to
kubernetes_fixture.py. It never connects to a real cluster. Synthetic success is
not Kubernetes integration or consumer/data-plane evidence. Do not run mutating
contract fuzzing against an existing customer resource.

## Product configuration and client

Set PRODUCT_INSTANCE to the reviewed existing observe-only instance ID. Set
PRODUCT_NAMESPACE to its Observation API namespace; PRODUCT_OBSERVATION_SERVICE
defaults to advanced-fabric-observation-api. The adapter RBAC example is in
../api/deploy/scoped-rbac.yaml and must match the configured instance.

```sh
fabric-http --endpoint https://fabric.example.invalid --token-file /private/product-token --ca-file /private/customer-ca.pem status
fabric-http --endpoint https://fabric.example.invalid --token-file /private/product-token plan --target fabric-instance --seconds 120 --receipt /private/plan.json
fabric-http --endpoint https://fabric.example.invalid --token-file /private/product-token execute --plan-file /private/plan.json --idempotency-key owner-change-unique-key
```

## Caller authorization boundary

This is a single-tenant operator-token MVP. One bearer token authorizes the
configured product API operations; reader/operator separation, OIDC and
per-caller roles are not implemented. The server ServiceAccount restrictions are
a separate Kubernetes adapter boundary, not product-caller role authorization.
Deploy separate fixed owner scopes rather than claiming this process supplies
multi-tenant access control.

### Dedicated HOT-CHECK mode

Run a separate instance per test subject and run. Give it an independent
`PRODUCT_HOTCHECK_TOKEN_FILE`, omit `PRODUCT_API_TOKEN_FILE`, and explicitly set
`PRODUCT_READ_ONLY`. The ordinary API routes are unavailable in this mode.
Use the existing TLS and service identity settings. The trusted installer sets
`PRODUCT_HOTCHECK_BINDING` as JSON with these fields:

- `subject` identifies the test principal. Its dedicated namespace is
  `advfab-check-<subject>` in `PRODUCT_NAMESPACE`.
- `run` is a unique DNS label beginning with `probe-`. Use it for the names
  of the test Pod, TrafficPolicy and probe receipt ConfigMap.
- `nodeDigest` is lowercase SHA-256 of the authorized node name.
  `policyUID` pins the pre-provisioned TrafficPolicy.
- `issued` and `expires` are Unix seconds with at most 900 seconds between them.

The installer must enforce namespace exclusivity, immutable test labels and
independent cleanup. Permit only the authorized single-use probe workload in
that namespace. Label all three resources with `advfab.org/subject` and
`advfab.org/hotcheck` set to the bound subject and run respectively. Configure
the policy with exactly those two matchLabels, destination class `cluster` and
initial profile `balanced`. The API service identity only needs named get on
that policy and ConfigMap, plus named patch on the policy in write mode. Never
grant the API identity write access to evidence or an operator credential.

Read `GET /v1/hotcheck/policy` for the ETag after the controller has resolved
the expected probe alone. Preview `POST /v1/hotcheck/policy` with `If-Match`,
`profile` and `dryRun=true`. Submit the same profile and ETag with
`dryRun=false` and the preview's `approval` digest. Both requests use server
dry-run. Commit uses UID and resourceVersion preconditions and an audit
annotation. Read back after resolution and repeat to restore `balanced`
before expiry. The installer must stop the probe and remove its policy even
on timeout or failure. Expiry denies further API calls and cannot itself
restore cluster resources.

A separate trusted producer records only synthetic probe flows in the named
ConfigMap. Each data key is a lowercase SHA-256 flow ID. Its JSON string has
`flowID`, `subject`, `run`, `policyUID`, `generation`, `profile`, `nodeDigest`,
`observedAt` (Unix seconds) and `outcome` (delivered or dropped).
`GET /v1/hotcheck/flows/{id}` only returns a matching receipt at most 60
seconds old. Controller resolution and a test flow outcome do not establish
dataplane enforcement. This API does not deploy the probe or inspect shared
traffic. Require independent consumer and enforcement evidence for acceptance.

#### Trusted probe receipt ingestion

Run `fabric-api ingest-hotcheck-receipt` as a one-shot process attached to the
trusted synthetic probe. Send one JSON object with the nine fields above to
standard input and close the stream. The probe must supply a unique flow ID and
its own observed outcome. The process does not open an HTTP listener, generate
traffic, collect packets or inspect site-level samples.

Use the same reviewed namespace, instance, Kubernetes TLS settings and
`PRODUCT_HOTCHECK_BINDING` as the reader. Set `PRODUCT_HOTCHECK_RECEIPT_UID`
to the pre-created ConfigMap UID and `PRODUCT_READ_ONLY=false` only on this
writer. Omit both HTTP bearer file settings. Mount a **separate** service
identity with get on the exact run TrafficPolicy and get/patch on the exact run
ConfigMap. Never let an API caller submit events directly or use the writer
identity.

The writer accepts up to 2048 bytes, rejects unrecognized fields, and checks
the current policy, subject, run, node digest, generation and freshness. It
uses a resourceVersion precondition, accepts at most 64 distinct flows per
run and refuses conflicting replays. After persistence it re-reads the receipt
and current policy. An error after a patch may leave a stored entry. Retry the
same event within the freshness window to recover its projected receipt.
A stale policy generation cannot be used as current evidence. The trusted
producer owns the factual observation and remains a deployment dependency.
