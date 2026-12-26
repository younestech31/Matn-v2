# Vendored upstream snapshot

- **Origin:** https://github.com/storytold/wordcraft
- **Pinned commit:** `18b29644beb1ee88259e7230d983c4156ef72e71` (v0.22.0)
- **License:** MIT OR Apache-2.0 (see `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `ATTRIBUTION.md`)
- **Vendored:** 2026-12-25 by the Matn extraction (Phase 1), byte-for-byte
  from the pinned tree except the exclusions below.

## Excluded from the snapshot

- `.git/`, build artifacts — never vendored.
- `apps/wordcraft-web` — Matn desktop v1 has no web build (ADR-004).
- `assets/app-icon` and `docs/brand/` — ArtCraft commercial branding
  assets; removed per the Matn brand rule (copyright notices retained).
- `docs/images/` (~5.4 MiB of screenshots) — documentation bulk with no
  build role.

Kept: `crates/`, `apps/wordcraft`, `apps/wordcraft-cli`, `xtask/`,
`assets/fonts/`, `packaging/`, `corpus/`, `docs/*.md`, `docs/adr/`,
`Cargo.toml`, `Cargo.lock`.

## craft-libs dependency

`Cargo.toml` keeps the original git dependencies pinned at
`c09cc994ba803972cbf7ae7f0c911035a6f43ce4`
(https://github.com/storytold/craft-libs), so this tree builds
unmodified wherever Cargo has network access to GitHub.

The full local-vendoring procedure (normal-dependency closure at the
pinned rev — measured 252 crates / 124.7 MiB raw, 96.9 MiB stripped —
then rewriting the git deps to `vendor/craft-libs` paths) is scripted in
`scripts/vendor-craft-libs.sh` at the Matn repository root. It is run
deliberately, in a Rust-capable environment, once the closure size fits
the delivery budget; until then the pinned git revs are the source of
truth.
