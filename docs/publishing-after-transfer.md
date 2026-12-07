# Publication after the repository transfer

Future workflows resolve image and chart publication paths from the repository
that actually runs them. For `pillars-infra/advanced-fabrics-core`, this means
the resolved repository image prefix (not published by this chart-only workflow)
and `oci://ghcr.io/pillars-infra/charts`. Chart push/signing and Artifact Hub metadata use the same resolved chart
namespace. The component declaration records the new future chart and GitHub
release locations.
The resolver lowercases GitHub repository names for OCI and rejects missing or
malformed input before publication.

This changes future publication destinations, not existing immutable artifacts.
Previously released chart/image digests remain under the previous GHCR owner;
keep those namespaces readable until consumers explicitly migrate. Chart runtime
image defaults, API groups, SPIFFE identities, Python import paths and existing
version metadata are independent of the GitHub organization and are preserved.
A repository transfer alone does not move GHCR packages or authorize publishing
to the previous organization's registry.

Before the next reviewed release, verify that the workflow token can create or
update the new owner's package paths and that package visibility matches the
intended audience. Public Artifact Hub listings need their repository URL
updated separately once the new chart location has been published. No release,
package overwrite or default-runtime migration is performed by this change.
