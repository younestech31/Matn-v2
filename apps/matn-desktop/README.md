# matn-desktop (Phase 2 — not yet built)

Planned egui/eframe/wgpu shell for مَتْن: six contract-first tabs
(`crates/matn-workspace`), contract-outline side pane, and the editor
canvas salvaged selectively from WordCraft's `ui-egui` over the vendored
engine `Session`. This directory is excluded from the Phase-0 workspace
on purpose: it gets its own crate (and the WordCraft core via
`vendor/wordcraft`, edition 2024 / Rust 1.95) in Phase 2.
See `docs/EXTRACTION-STUDY-AR.md` §6 and §8.
