# Upstream & licenses — WordCraft derivation

## Pinned upstream (studied 2026-12-25)

| Item | Value |
|---|---|
| Project | WordCraft (`storytold/wordcraft`) |
| Commit studied | `18b29644beb1ee88259e7230d983c4156ef72e71` |
| Workspace version there | `0.22.0`, `edition = "2024"`, `rust-version = "1.95"` |
| License there | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, `ATTRIBUTION.md`) |
| External library pin | `storytold/craft-libs` rev `c09cc994ba803972cbf7ae7f0c911035a6f43ce4` (single git rev for ~31 `craft-*` crates + the `craft` UI framework) |

Full measurement and keep/reshape/drop verdicts: `EXTRACTION-STUDY-AR.md`.

## Vendoring obligations (Phase 1 — not yet vendored in this repo)

- Keep `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE` and copyright attribution
  in the vendored tree and in any distributed binary's notices.
- Remove ArtCraft **trademark brand assets** from the Matn distribution
  (upstream `docs/brand/LICENSE-brand.txt` says the brand kit is *not*
  open source and usable unmodified only): brand logos/marks under
  `docs/brand/` must not ship in Matn. Code-drawn MIT/Apache-2.0 UI icons
  are fine; WordCraft/ArtCraft product names in user-visible strings get
  replaced by مَتْن branding.
- Vendor `craft-libs` at the pinned rev (mirror or subtree) so builds are
  reproducible without a moving git dependency; commit `Cargo.lock`.
- Optional build-time data used upstream: `CRAFT_FONTS_DIR` (embedded
  fonts, incl. an Arabic face) and `CRAFT_I18N_DIR` (proofing/i18n data).
  Matn Phase 1 must decide its own shipped Arabic font bundle and record
  its license (OFL fonts keep their license text).

## Status in this repo (Phase 0)

No WordCraft code is vendored yet. `crates/matn-*` are original Rust ports
of the *behavior* of `younestech31/Matn` (Python), with its golden tests.
That behavior — lifecycle rules, tafqeet wording, token syntax — is re-derived
from observation of the original system's outputs and tests, which the
original codebase itself flags as "inferred" wording (`letters.py` docstring).
