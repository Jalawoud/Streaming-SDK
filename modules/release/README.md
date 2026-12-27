# GitHub module releases

Each app commits its own trusted public keys, contracts and targets in
`updates/channels.json`. The SDK reads those pins from the application binary.
Each channel has a dedicated GitHub environment named `modules-<channel>`,
restricted to the main branch. Its `MODULE_SIGNING_KEY` secret is a hex-encoded
32-byte Ed25519 seed. Keep the recovery copy encrypted outside the repository.
A change of key requires distributing new application pins.

Use **Actions → Core module releases → Run workflow** on main to publish
manually. The same workflow runs every four hours. A new main revision
triggers unsigned platform builds in read-only jobs. Only the publisher
receives the matching key. It checks the inventory and file types and
uploads SHA-256 named payloads before updating the signed `latest.json`.
Unchanged modules retain their versions, including across promotions.

The rolling GitHub Releases are `modules-canary`, `modules-pre-release` and
`modules-stable`. The tag identifies the feed. Use the signed catalog for
its actual source revision. Each Canary publication also archives its signed
catalog as `snapshot-<unix-seconds>.json`. On every run, including when main
has no changes, the promotion jobs choose the newest snapshot published at
least 7 or 14 full days ago. Both ages start at Canary publication. The jobs
verify Canary signatures and payload digests and sign the same bytes and
versions for the destination. Until a snapshot qualifies the channel has a
signed empty index and the application continues using bundled components.

Rerun a failed job on current main. Avoid changing or deleting release assets
by hand. To pause distribution of new versions, disable the workflow in the
application repository. Disabling the workflow leaves existing feeds readable.
Private Rust ABI modules require a matching distribution baseline and use
the [separate distribution publisher](../README.md). For local validation,
run `python3 -B modules/release/test_release.py` with Python and cryptography.
