//! Attestation — the approval fingerprint record. Port of
//! `approval.py`: an attestation row carries the SHA-256 of the draft
//! snapshot and of the produced DOCX, the signer, timestamp and a
//! human attestation number; the draft is then frozen (edits require
//! a new, audited revision). Approval anchors to the depot so a deed
//! can be approved before indexing (`ATT-2026-D0001`).

use crate::sha256::sha256_hex;

/// `ATT-2026-D0001` before indexing (tag `D`) or `ATT-2026-0001`,
/// with `-{bis}` and `-R{revision}` suffixes.
pub fn attestation_number(year: i64, num: i64, bis: i64, revision: i64, tag: &str) -> String {
    let suffix = if bis == 0 {
        String::new()
    } else {
        format!("-{bis}")
    };
    let rev = if revision <= 1 {
        String::new()
    } else {
        format!("-R{revision}")
    };
    format!("ATT-{year}-{tag}{num:04}{suffix}{rev}")
}

pub fn hash_markdown(markdown: &str) -> String {
    sha256_hex(markdown.as_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActeRef {
    pub id: i64,
    pub year: i64,
    pub num: i64,
    pub bis: i64,
}

/// The payload inserted as one `attestation` row (final schema after
/// migrations 0003/0006/0008, including the template pin column the
/// service sets at approval time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestationPayload {
    pub depot_id: i64,
    pub acte_id: Option<i64>,
    pub brouillon_id: Option<i64>,
    pub number: String,
    pub revision_no: i64,
    pub signer: String,
    pub created_at: String,
    pub brouillon_sha: String,
    pub docx_sha: String,
    pub doc_path: String,
    pub notes: String,
    pub template_sha: String,
}

/// Port of `approval.build`: pure payload construction.
/// `created_at` is supplied by the caller (the reference uses its
/// single `utcnow()` source) to keep this deterministic and testable.
pub fn build_attestation(
    depot_id: i64,
    depot_year: i64,
    depot_ref_no: i64,
    acte: Option<&ActeRef>,
    markdown: &str,
    docx_bytes: &[u8],
    doc_path: &str,
    signer: &str,
    notes: &str,
    revision: i64,
    brouillon_id: Option<i64>,
    created_at: &str,
    template_sha: &str,
) -> AttestationPayload {
    let (number, acte_id) = match acte {
        Some(a) => (
            attestation_number(a.year, a.num, a.bis, revision, ""),
            Some(a.id),
        ),
        None => (
            attestation_number(depot_year, depot_ref_no, 0, revision, "D"),
            None,
        ),
    };
    AttestationPayload {
        depot_id,
        acte_id,
        brouillon_id,
        number,
        revision_no: revision,
        signer: signer.to_string(),
        created_at: created_at.to_string(),
        brouillon_sha: hash_markdown(markdown),
        docx_sha: sha256_hex(docx_bytes),
        doc_path: doc_path.to_string(),
        notes: notes.to_string(),
        template_sha: template_sha.to_string(),
    }
}

pub fn verify_docx(payload: &AttestationPayload, docx_bytes: &[u8]) -> bool {
    sha256_hex(docx_bytes) == payload.docx_sha
}

pub fn verify_snapshot(payload: &AttestationPayload, markdown: &str) -> bool {
    hash_markdown(markdown) == payload.brouillon_sha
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
        assert_eq!(
            attestation_number(2026, 12345, 0, 3, "D"),
            "ATT-2026-D12345-R3"
        );
    }

    #[test]
    fn build_and_verify_pre_indexing() {
        let payload = build_attestation(
            9,
            2026,
            12,
            None,
            "# عقد\nنص",
            b"PKG\x03\x04 fake docx",
            "vault/ab12.docx",
            "local",
            "",
            2,
            Some(44),
            "2026-03-04T10:00:00+00:00",
            "",
        );
        assert_eq!(payload.number, "ATT-2026-D0012-R2");
        assert_eq!(payload.acte_id, None);
        // Golden SHA-256 of "# عقد\nنص" from Python hashlib.
        assert_eq!(
            payload.brouillon_sha,
            "26e9471f8fc67ba71d05bd66962537c562008eb747a21eaecc5bce7544d624a3"
        );
        assert!(verify_snapshot(&payload, "# عقد\nنص"));
        assert!(verify_docx(&payload, b"PKG\x03\x04 fake docx"));
        assert!(!verify_docx(&payload, b"tampered"));
    }

    #[test]
    fn build_indexed_uses_acte_numbering() {
        let acte = ActeRef {
            id: 5,
            year: 2026,
            num: 980,
            bis: 1,
        };
        let payload = build_attestation(
            9,
            2026,
            12,
            Some(&acte),
            "x",
            b"y",
            "p",
            "s",
            "",
            1,
            Some(3),
            "2026-01-01T00:00:00+00:00",
            "tplsha",
        );
        assert_eq!(payload.number, "ATT-2026-0980-1");
        assert_eq!(payload.acte_id, Some(5));
        assert_eq!(payload.template_sha, "tplsha");
    }
}
