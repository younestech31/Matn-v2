//! Attestation numbers — port of `approval.attestation_number`:
//! `ATT-2026-D0001` before indexing (tag `D`), `ATT-2026-0001` after,
//! `-R2` revision suffix, `{num:04d}` with a `-{bis}` duplicate suffix.

/// Format an attestation number. `tag` is `""` for an indexed deed or
/// `"D"` for a pre-indexing deposit attestation.
pub fn attestation_number(year: i64, num: i64, bis: i64, revision: i64, tag: &str) -> String {
    let suffix = if bis == 0 { String::new() } else { format!("-{bis}") };
    let rev = if revision <= 1 { String::new() } else { format!("-R{revision}") };
    format!("ATT-{year}-{tag}{num:04}{suffix}{rev}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(attestation_number(2026, 1, 0, 1, "D"), "ATT-2026-D0001");
        assert_eq!(attestation_number(2026, 1, 0, 1, ""), "ATT-2026-0001");
        assert_eq!(attestation_number(2026, 42, 0, 2, ""), "ATT-2026-0042-R2");
        assert_eq!(attestation_number(2026, 7, 1, 1, ""), "ATT-2026-0007-1");
        assert_eq!(attestation_number(2026, 12345, 0, 3, "D"), "ATT-2026-D12345-R3");
    }
}
