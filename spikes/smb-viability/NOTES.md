# Spike: in-app SMB client viability (MVP-PLAN R1)

**Date:** 2026-08-01  
**Branch:** `phase-5-smb-spike`  
**Question:** Can Phase 5 ship an in-app SMB provider, or should MVP NAS
browsing stay on OS mounts (Tier 1 LocalProvider + `LocationKind::Network`)?

## Decision (summary)

**Assisted OS mount for MVP Tier 3.** Do not add an in-app `SmbProvider` or
`libsmbclient`/GPL to the default build. Revisit when a pure-Rust client is
clearly production-ready (see ADR-0038).

## Candidates (crates.io, as of 2026-08-01)

| Crate | Age | License (crate) | Notes |
| ----- | --- | --------------- | ----- |
| [`smb2`](https://crates.io/crates/smb2) | ~102 days (created 2026-04-21) | MIT OR Apache-2.0 | Promising pipelined SMB2/3; 0.15.x with same-day churn; ~11k downloads; single maintainer. Meets calendar ≥90d but **not** “clearly viable.” |
| [`smb`](https://crates.io/crates/smb) | ~540 days | MIT | Older pure-Rust client; sequential I/O (slow transfers per `smb2` author); still 0.x. Compiles in this spike (`compile-check/`). |
| [`pavao`](https://crates.io/crates/pavao) | ~4 years | MIT on 0.2.16 (earlier GPL-3.0) | Wraps **libsmbclient** — native dep + GPL contamination risk for default Quickthorn binary. Rejected. |

## Compile check

`compile-check/` depends on `smb = "0.11"` and `cargo check` succeeded
(2026-08-01). No live Samba browse was required once maturity/GPL filters
eliminated a clear in-app winner — per R1 “prefer assisted-mount if spike
fails quickly.”

## Why not implement SmbProvider now

1. **No clearly production-ready pure-Rust pick** for a shipping FM (0.x churn,
   limited adoption, or known perf gaps).
2. **GPL path is off the table** for the default build.
3. **Tier 1 already browses OS SMB/NFS mounts** via Locations; product gap is
   docs + verify glue, not a new VFS stack.

## MVP path

1. User mounts share with the OS (`mount.cifs`, Finder, Map Network Drive, …).
2. Quickthorn enumerates it as `kind=network` and opens via `locations.open` /
   LocalProvider (listing deadlines already shipped).
3. Document recipes + thin CLI verify (`quickthorn-cli drives --kind network`,
   workspace product loop).

## Revisit trigger

Open a `phase-5-smb-provider` change when a pure-Rust client has stable minors,
proven browse+read against Samba + a consumer NAS under `spikes/`, and team
accepts the dependency. Until then, in-app SMB remains deferred.
