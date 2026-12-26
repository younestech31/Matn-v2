# Upstream & licenses — WordCraft derivation

## Pinned upstream revisions

| Item | Value |
|---|---|
| Project | WordCraft (`storytold/wordcraft`) |
| Studied and vendored commit | `18b29644beb1ee88259e7230d983c4156ef72e71` |
| WordCraft version | `0.22.0`, Edition 2024, Rust 1.95 |
| WordCraft license | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `ATTRIBUTION.md`) |
| Craft-libs pin | `storytold/craft-libs` rev `c09cc994ba803972cbf7ae7f0c911035a6f43ce4` |

## Current vendoring status

As of 2026-12-26, the branch `arena/8b8c58b7-matn-v2` contains:

- `vendor/wordcraft`: the studied WordCraft tree.
- `vendor/craft-libs`: the normal dependency closure and patch forks
  prepared by `scripts/vendor-craft-libs.sh` (252 crates in the measured
  closure; approximately 120 MiB stripped).
- 41 Craft-libs Git dependency references rewritten to local path
  dependencies in the WordCraft manifests.

This does **not** yet constitute a fully offline or verified build.
The `[patch.crates-io]` entries for the Storytold egui/winit forks still
refer to pinned Git revisions. A build can therefore still need network
access unless those repositories are also mirrored or vendored.
The audit-centralization changes passed Rust CI on run #67. Later changes
added the OS-secret-store backends, automatic-vault lifecycle, offline
Ed25519 licensing, and export/delivery licence gates. The latest workflow
for those changes was still pending at the 2026-12-26 readiness checkpoint;
do not treat the earlier green run as verification of the newer security
code. The resolved `Cargo.lock` files are uploaded as CI artifacts rather
than committed. The licensing implementation adds `ring` and `chrono`
to `matn-services`; OS backends still require native Windows/macOS runtime
verification.

## License and branding obligations

- Preserve upstream `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, and
  copyright attribution in the source distribution and in notices shipped
  with any binary that contains upstream code.
- Do not ship ArtCraft trademark/brand-kit assets from upstream
  `docs/brand/`. The upstream brand-kit license is distinct from the
  code license. Replace user-visible WordCraft/ArtCraft product branding
  with مَتْن branding where permitted.
- Review licenses for every additional font, icon, codec, and build-time
  data bundle included in Matn. In particular, Arabic fonts must be
  selected deliberately and their license notices retained.

## Build and integration implications

- WordCraft uses Edition 2024 and Rust 1.95; use Rust 1.95 for initial
  integration validation.
- The root Matn workspace intentionally excludes `vendor/wordcraft`,
  `vendor/craft-libs`, and the planned `apps/matn-desktop`. Passing
  `cargo test --workspace` at the root will not by itself compile the
  excluded WordCraft workspace.
- Validate WordCraft separately with its own manifest before wiring the
  selected document/editor crates into Matn. Do not add the entire old
  WordCraft UI surface to the product by default.
- Keep the Matn ribbon and editing workflow specific to notarial work.
  Reuse document model, layout, text shaping, DOCX and rendering
  capabilities selectively; do not expose unrelated WordCraft features.

Full measurement and keep/reshape/drop decisions are documented in
`EXTRACTION-STUDY-AR.md`. Current implementation gaps and acceptance
gates are in `PHASE-2-READINESS-AR.md`.
