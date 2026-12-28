# Windows managed seat release

Amaterasu loads `host.session.seats` on Windows x64. The `managed-seat/1` contract
covers the console controller, its two C# sources, the profile worker script,
the seat launcher, bounded GPU pacing parameters and a matching copy of the optional ReShade add-on. They use
the existing managed-worker command line and seat pipe protocol. Host-owned
account policy, session ownership, drivers and the core worker stay in the host.
Changing those interfaces requires a compatible host release.

Build the matched Windows package with the host's usual packaging process.
From the SDK root, use the target reported by `vibeshine-core modules list`.
For example, for an MSVC x64 build:

```sh
python modules/seat-helpers/pack.py Amaterasu-Windows-x64 seat.bin
python modules/publish.py feed publisher.pem seat.bin host.session.seats managed-seat/1 x86_64-pc-windows-msvc 0.1.1
```

The packer defaults preserve the current pacing behavior. For example, append
`--recovery-samples 4 --recovery-per-mille 15` to the pack command to increase
a recovering game's cap by 1.5% after four eligible samples. Run `pack.py -h`
for overload and contention controls. Each floor limits a single reduction as
a percentage of the current cap. The host still attributes usage by instance
and seat, enforces the user's budget, borrowing choice and stream ceiling,
and rejects unsupported tuning values before activating any member.

Installations must use an administrator-controlled application directory,
including all child directories, readable by the participating accounts.
The controller runs privileged code. Use a trusted distribution signing key
and an administrator-provisioned `streaming-modules.json` directly beside
`vibeshine-core.exe`. Set `STREAMING_MODULES` to that file's exact absolute
path in both the updater and host. Use the [SDK source configuration](../README.md)
with ID `host.session.seats`. A user profile location is ineligible.

Run the following from a terminal with write access to that installation:

```powershell
$env:STREAMING_MODULES = (Resolve-Path .\streaming-modules.json).Path
.\vibeshine-core.exe modules check host.session.seats
.\vibeshine-core.exe modules update host.session.seats
.\vibeshine-core.exe modules status host.session.seats
```

On update the SDK verifies the signed release and stages the complete set
under `AmaterasuSeat-<sha256 of seat.bin>` before selecting it. The host
pins all helpers together when first needed and holds them for its lifetime.
Restart the console host while idle to pick up a change. A damaged selection
falls back to all bundled helpers. Use `modules rollback host.session.seats` to
select the preceding valid release or the bundle. Retain previous directories
while processes or rollback selections may reference them.

The optional add-on remains a manual per-game installation. Only where allowed
by the game, close it and copy the selected release's `AmaterasuSeat.addon64`
into its configured ReShade add-on directory. Roll back that copy separately.
