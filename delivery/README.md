# Independent infrastructure candidate delivery

This candidate adds a native Rust management API and HTTP-only `fabricctl` client. It does not invoke kubectl or accept customer cluster credentials on the client. Kubernetes identity stays on the API server and is restricted to declared resources. The customer supplies their own cluster identity, product authentication, TLS identity, configuration and artifact location. No service-backend, RE8CH account, Scalar hosted account or Artifact Hub access is required.

The API terminates TLS1.3 itself. Plain HTTP is restricted to loopback QA. TLS certificate/key projections reload every30 seconds while keeping the last valid identity. Product authentication is reread on each request; Kubernetes token and CA bundles are reread for each cluster operation. Unchanged CA bundles reuse the existing connection pool. Invalid CA/auth replacements fail closed. Mounted Secret directories are used without subPath. Customers retain ownership of Secrets and mutable runtime state; the API chart creates neither.

`charts/fabric-api` requires image.digest, auth.existingSecret and tls.existingSecret. Resource mutation is restricted to the named owner targets. One replica and Recreate updates are intentional because unexecuted plans are process-local. API upgrades have a brief planned outage; no zero-downtime or multi-replica plan-cache claim is made. Durable operation receipts survive API restarts in the target resource; a restarted process requires a fresh plan for work not yet executed.

The isolated `api-v*` candidate workflow runs native Rust checks and Helm boundary checks, publishes signed amd64/arm64 images, and creates a prerelease with chart archives, OpenAPI, native Linux tools, digest manifest and SHA256SUMS. It does not trigger the existing v* production release flow. Download the matching `fabricctl-linux-amd64` or `fabricctl-linux-arm64`, verify SHA256SUMS and use gh attestation verify --repo pillars-infra/advanced-fabrics-core on the downloaded binary, install it under the `fabricctl` name, and use its --help/API README for the endpoint and private token/CA flags. macOS native binaries are not published by this workflow yet.

This is component delivery. A successful API write or readiness endpoint is not DNS/HTTP/QUIC consumer verification, and a rendered chart is not a clean full-product install. Product bootstrap, installation, upgrade, resume, uninstall and Chrome onboarding acceptance are tracked separately. Python remains in existing runtime controllers and QA; the owned management API/client kernel is Rust.

Authentication scope: PublicEdge has reader/operator product roles. Among and Fabric currently expose a single-installation operator token. These candidates do not claim organization-wide OAuth/OIDC or fine-grained multi-tenant RBAC.

Release assets include per-platform compressed Docker image archives and attested hashes for anonymous download. This provides a distribution route independent of GHCR account/visibility settings and allows customers to import or mirror into their own artifact store. Publishing a new GHCR package does not by itself establish anonymous pullability; that is checked independently and must not be claimed from a successful push. The installer currently requires reachable image references or preloaded images; automatic archive import/mirroring is a separate bootstrap capability.

Identity/artifact ownership: serviceAccount.create=false with serviceAccount.name selects a customer-owned identity without adopting or deleting that ServiceAccount. The chart adds only its declared role bindings and does not remove other grants an external identity may already have. imagePullSecrets references existing customer registry credentials and never creates or reads their material. Actual authenticated private-registry pulling is separate from validating these references.

## Component files and releases

Each release carries one `<component>.bundle.json` per component, ready for an installer to apply: `fabric-runtime` and `fabric-api` (`delivery/components.json`). They are rendered from the charts in this repository with the images of the same release and listed in `delivery-manifest.json`. An installer refers to the release and its digest; it keeps no copy and needs to know nothing else about this product.

The component names, the setting names in `answers` and the file format are an interface. To change one, first release a version that accepts both forms, then let installers move, then drop the old form in a later release.

To release, raise the version in `Chart.yaml`, merge, and run the "Cut a release" workflow from `main` with the new tag. It checks that every check of that commit has passed, creates the tag and starts the release. Nobody needs to push a tag.
