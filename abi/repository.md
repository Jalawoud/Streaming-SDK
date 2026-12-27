# Client repository

Open `repository` with the `managers` feature enabled. Only trusted application code may own this endpoint. A source can contain a network address. Review the address and publisher fingerprint independently before any trust decision. Pass only trusted native package directories and independently pinned local public keys. No method accepts an edited store snapshot for persistence.

Use `{}` for validation helpers. To work with an application's actual store use `{"id":"org.example.viewer","version":"1.0.0"}` with optional `private_data` and `bundled_plugins` absolute directories. The SDK prepares these paths during open. No peer is needed. JSON arrays in the tables specify positional arguments. Use null for an ignored input. SDK errors return FAILED with the public problem code and message when available. Invalid request formats return INVALID.

## Validation and preview

| Method | Input | Output |
|---|---|---|
| manifest.valid_id, paths.valid_id | ID string | Boolean under the respective naming rules |
| manifest.catalog, manifest.validate | [Catalog or Manifest](../plugins/src/plugins/manifest.rs), respectively | null after structural validation |
| manifest.preference | Manifest | Conflicting built-in preference or empty string |
| manifest.platform | [Manifest, client version] | Issue with code and message, or null |
| manifest.relationships | [candidate Manifest, array of enabled Manifests excluding candidate] | Issue or null |
| manifest.config | [Manifest, settings overrides] | null after validation |
| manifest.effective | [Manifest, settings overrides] | Projected UI configuration including defaults. Validate before use |
| source.official | ignored | Bundled signed Source |
| source.preview | Address | Source without persisting approval |
| source.confirm | [address, approved fingerprint] | Fresh Source after fingerprint comparison, without persistence |
| source.refresh | Existing Source | Refreshed Source under the existing trust lineage, without persistence |
| source.validate, source.receipt | [Source](../plugins/src/plugins/repository.rs) | null after validation for current use or historical receipt use, respectively |
| source.admits | [current Source, receipt Source] | Both sources are validated before lineage comparison |
| source.trusts_key | [Source, key] | Key lineage membership for installed receipts |
| paths.system_launcher | Executable path | Boolean |
| slot.key_claim, slot.layout | Key name or versioned contract respectively | Claim string, or layout with sharing and platform support |
| face.supported | ignored | Boolean |
| face.apply | [four-element permutation, button mask] | Remapped mask |

Remote preview, confirmation, refresh, installation, artifact acquisition and update may block on network I/O. Source validation authenticates the supplied data against its signed catalog. The application still needs a trusted address and independently verified fingerprint. Preserve all Source fields verbatim.

## Persistent client operations

| Method | Input | Output |
|---|---|---|
| paths | ignored | Identity, version and prepared paths |
| paths.pairing, paths.bundled, paths.existing, paths.ensure | ignored | Pairing directory, bundled directory, existing store or newly ensured store, with null for absent optional paths |
| core | ignored | Application provider descriptors |
| slot.beside, slot.select, slot.arrange | Versioned contract string | Packaged provider, selected configuration or ordered plugins and claim chain |
| store.read | ignored | SDK library snapshot, including private install receipts. Keep this private |
| store.verify | Installed ID | null after checking the installed package and receipt |
| store.issue | Manifest | Compatibility or dependency issue, or null |
| state | ignored | Current client UI state |
| preview | Address | Catalog preview |
| trust | [address, approved fingerprint] | Updated client UI state |
| refresh, remove | Address | Updated client UI state |
| install | [repository address, plugin ID] | Updated state after verification and installation, initially disabled |
| update, uninstall | Plugin ID | Updated state |
| enable | [plugin ID, boolean] | Updated state |
| save | [settings owner, displayed revision, settings overrides] | Updated state after revision check |
| choose | [claim, plugin ID] | Updated state |

These methods use the existing manager and storage implementation. The [managers domain](managers.md) also provides the original protocol envelope and active managed selections.

## Explicit data-only operation

Use `artifact` with `[address,id,strength]` to fetch a manifest-listed artifact from the current store, check its compatibility, digest, signature, identity and contract, then use the verified data on this handle. Use `verify` with `[absolute package directory,absolute trusted public key path,strength]` for an explicitly selected local signed package. Neither method installs or enables the package. The host must decide whether to offer manual selection. Use managed selections to follow the enabled set automatically.

Both methods return the verified ID and contract. Supply null strength to keep the original operation, or a percentage from 0 to 100 for a luma table. On failure the previous operation is discarded. `release` clears it explicitly. Closing the handle also drops the operation.

* `map` takes a JSON button mask and returns the corresponding signed face map result.
* `luma8` and `luma10` take and return raw plane bytes. Ten-bit input uses whole little-endian 16-bit samples.
* `table` takes a boolean for ten-bit mode and returns 1,024 JSON lookup values.
