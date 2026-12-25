//! Vault file store — port of `Vault` in `export.py`.
//!
//! Opaque UUID-named files under a root directory. When sealed, every
//! payload is AES-256-GCM sealed before touching disk (AAD = full
//! vault-relative path, so moving a file invalidates it). Writes are
//! atomic (`.part` + rename) and refused entirely while the vault is
//! configured-but-locked — no orphan plaintext (REQ-SEC-06). Paths can
//! never escape the root (`..`, absolute, empty/dot segments refused;
//! existing files are canonicalized and re-checked).

use crate::crypto::{is_sealed, open_sealed, seal};
use crate::error::{Result, StorageError};
use matn_domain::vault_names::StoredFile;
use std::path::{Path, PathBuf};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

#[derive(Debug, Clone)]
pub enum VaultMode {
    /// No encryption configured: payloads stored as-is (legacy/dev).
    Plain,
    /// Encryption configured and unlocked: seal with this DEK.
    Sealed(Vec<u8>),
    /// Encryption configured but locked: writes refused, sealed reads refused.
    Locked,
}

#[derive(Debug, Clone, Default)]
pub struct VaultInventory {
    pub files: usize,
    pub plaintext: Vec<String>,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VaultUsage {
    pub files: usize,
    pub bytes: u64,
}

pub struct Vault {
    root: PathBuf,
    root_canon: PathBuf,
    mode: VaultMode,
}

fn new_uuid_hex() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    // UUIDv4 shape (version/variant bits), rendered as 32 lowercase hex.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical AAD for a vault path: posix-normalized relative path
/// (backslashes → slashes, duplicate slashes and `.` segments dropped).
pub fn aad_for(rel_path: &str) -> Vec<u8> {
    let normalized = rel_path.replace('\\', "/");
    let joined = normalized
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect::<Vec<_>>()
        .join("/");
    joined.into_bytes()
}

impl Vault {
    /// Current mode (Plain / Sealed / Locked) — lets callers tell a
    /// locked vault (hard error) from a damaged entry (recoverable).
    pub fn mode(&self) -> &VaultMode {
        &self.mode
    }

    pub fn open(root: impl AsRef<Path>, mode: VaultMode) -> Result<Vault> {
        let root = root.as_ref().to_path_buf();
        std::fs::create_dir_all(&root).map_err(|e| msg(e.to_string()))?;
        let root_canon = std::fs::canonicalize(&root).map_err(|e| msg(e.to_string()))?;
        Ok(Vault {
            root,
            root_canon,
            mode,
        })
    }

    pub fn plain(root: impl AsRef<Path>) -> Result<Vault> {
        Self::open(root, VaultMode::Plain)
    }

    pub fn sealed(root: impl AsRef<Path>, dek: Vec<u8>) -> Result<Vault> {
        Self::open(root, VaultMode::Sealed(dek))
    }

    pub fn locked(root: impl AsRef<Path>) -> Result<Vault> {
        Self::open(root, VaultMode::Locked)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a vault-relative path; anything escaping the root (or
    /// malformed: absolute, `..`, `.`, empty segments) is refused.
    /// Whether a vault entry exists (no decryption attempted).
    pub fn exists(&self, rel_path: &str) -> bool {
        match self.path(rel_path) {
            Ok(p) => p.is_file(),
            Err(_) => false,
        }
    }

    pub fn path(&self, rel_path: &str) -> Result<PathBuf> {
        let rejected = || msg(format!("مسار خارج الخزنة مرفوض: {rel_path} (SEC-01)"));
        let raw = rel_path.replace('\\', "/");
        if raw.is_empty() || raw.starts_with('/') {
            return Err(rejected());
        }
        let segments: Vec<&str> = raw.split('/').collect();
        if segments
            .iter()
            .any(|s| s.is_empty() || *s == ".." || *s == ".")
        {
            return Err(rejected());
        }
        let candidate = self.root.join(&raw);
        // Existing targets (or parents) may be symlinks: canonicalize
        // the deepest existing ancestor and re-check containment.
        let mut probe = candidate.clone();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) => probe = parent.to_path_buf(),
                None => break,
            }
        }
        let probe_canon = std::fs::canonicalize(&probe).map_err(|e| msg(e.to_string()))?;
        if !probe_canon.starts_with(&self.root_canon) {
            return Err(rejected());
        }
        Ok(candidate)
    }

    /// The only write path into the vault. Returns the plaintext SHA-256.
    pub fn put(&self, rel_path: &str, payload: &[u8], aad: Option<&[u8]>) -> Result<String> {
        let binding = aad.map(|a| a.to_vec()).unwrap_or_else(|| aad_for(rel_path));
        let sealed: Vec<u8> = match &self.mode {
            VaultMode::Locked => {
                return Err(StorageError::Locked(
                    "الخزنة مقفلة: لا تُكتب أي ملفات قبل إدخال عبارة المرور (REQ-SEC-06)".into(),
                ));
            }
            VaultMode::Sealed(dek) => seal(dek, payload, &binding)?,
            VaultMode::Plain => payload.to_vec(),
        };
        let path = self.path(rel_path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| msg(e.to_string()))?;
        }
        let tmp = path.with_file_name(format!(
            "{}.part",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        std::fs::write(&tmp, &sealed).map_err(|e| msg(e.to_string()))?;
        std::fs::rename(&tmp, &path).map_err(|e| msg(e.to_string()))?;
        Ok(matn_domain::sha256_hex(payload))
    }

    /// Store under a fresh opaque name `{kind}/{uuid[:2]}/{uuid}.{kind}`.
    pub fn store(&self, payload: &[u8], kind: &str, aad: Option<&[u8]>) -> Result<StoredFile> {
        let ident = new_uuid_hex();
        let rel = format!("{kind}/{}/{ident}.{kind}", &ident[..2]);
        let digest = self.put(&rel, payload, aad)?;
        Ok(StoredFile {
            uuid: ident,
            rel_path: rel,
            bytes: payload.len(),
            sha256: digest,
        })
    }

    pub fn read(&self, rel_path: &str, aad: Option<&[u8]>) -> Result<Vec<u8>> {
        let path = self.path(rel_path)?;
        let blob = std::fs::read(&path).map_err(|e| msg(e.to_string()))?;
        if !is_sealed(&blob) {
            return Ok(blob);
        }
        let dek = match &self.mode {
            VaultMode::Plain => return Err(msg("خزنة مشفّرة بلا مفتاح — لا يمكن القراءة")),
            VaultMode::Locked => {
                return Err(StorageError::Locked(
                    "الخزنة مقفلة: أدخل عبارة المرور لفتحها".into(),
                ));
            }
            VaultMode::Sealed(dek) => dek,
        };
        if let Some(aad_bytes) = aad {
            return open_sealed(dek, &blob, aad_bytes);
        }
        // Standard AAD = full path. Legacy AADs (top component, then
        // extension) are tried as a migration path and re-sealed.
        let canonical = aad_for(rel_path);
        let top = rel_path
            .replace('\\', "/")
            .split('/')
            .next()
            .unwrap_or("")
            .as_bytes()
            .to_vec();
        let legacy = Path::new(rel_path)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "docx".to_string())
            .into_bytes();
        let attempts: [&[u8]; 3] = [&canonical, &top, &legacy];
        for (index, attempt) in attempts.iter().enumerate() {
            if let Ok(payload) = open_sealed(dek, &blob, attempt) {
                if index > 0 {
                    self.put(rel_path, &payload, None)?;
                }
                return Ok(payload);
            }
        }
        Err(msg(format!(
            "تعذّر فتح {rel_path}: المفتاح أو المسار لا يطابقان (SEC-01)"
        )))
    }

    fn walk_files(&self) -> Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).map_err(|e| msg(e.to_string()))?;
            for entry in entries {
                let entry = entry.map_err(|e| msg(e.to_string()))?;
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.is_file() {
                    out.push(path);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn rel_of(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().into_owned())
    }

    /// Real inventory: any unsealed file on disk counts as a breach.
    pub fn inventory(&self) -> Result<VaultInventory> {
        let mut files = 0usize;
        let mut plaintext = Vec::new();
        for path in self.walk_files()? {
            files += 1;
            let head = read_head(&path, 8);
            if !is_sealed(&head) {
                plaintext.push(self.rel_of(&path));
            }
        }
        Ok(VaultInventory {
            encrypted: plaintext.is_empty() && files > 0,
            plaintext,
            files,
        })
    }

    pub fn encrypted_on_disk(&self, rel_path: &str) -> Result<bool> {
        let head = read_head(&self.path(rel_path)?, 8);
        Ok(is_sealed(&head))
    }

    pub fn usage(&self) -> Result<VaultUsage> {
        let mut usage = VaultUsage::default();
        for path in self.walk_files()? {
            usage.files += 1;
            usage.bytes += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        }
        Ok(usage)
    }

    /// Delete one file inside the vault (fixed-path files only; never
    /// produced documents). Returns true when a file was removed.
    pub fn delete(&self, rel_path: &str) -> Result<bool> {
        let target = self.path(rel_path)?;
        if !target.is_file() {
            return Ok(false);
        }
        std::fs::remove_file(&target).map_err(|e| msg(e.to_string()))?;
        Ok(true)
    }

    /// One-time migration: seal every plaintext file (requires Sealed mode).
    pub fn reencrypt_all(&self) -> Result<usize> {
        let dek = match &self.mode {
            VaultMode::Sealed(dek) => dek.clone(),
            _ => return Err(msg("الخزنة مقفلة أو غير مهيأة لإعادة التشفير")),
        };
        let mut count = 0usize;
        for path in self.walk_files()? {
            let blob = std::fs::read(&path).map_err(|e| msg(e.to_string()))?;
            if is_sealed(&blob) {
                continue;
            }
            let rel = self.rel_of(&path);
            let sealed = seal(&dek, &blob, &aad_for(&rel))?;
            std::fs::write(&path, &sealed).map_err(|e| msg(e.to_string()))?;
            count += 1;
        }
        Ok(count)
    }
}

fn read_head(path: &Path, limit: usize) -> Vec<u8> {
    use std::io::Read;
    match std::fs::File::open(path) {
        Ok(mut f) => {
            let mut buf = vec![0u8; limit];
            match f.read(&mut buf) {
                Ok(n) => {
                    buf.truncate(n);
                    buf
                }
                Err(_) => Vec::new(),
            }
        }
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::seal_with_nonce;

    fn test_root(tag: &str) -> PathBuf {
        let unique = format!("matn-vault-test-{tag}-{}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn plain_put_read_and_store() {
        let root = test_root("plain");
        let vault = Vault::plain(&root).unwrap();
        let digest = vault.put("docs/ab/x.docs", b"payload", None).unwrap();
        assert_eq!(digest, matn_domain::sha256_hex(b"payload"));
        assert_eq!(vault.read("docs/ab/x.docs", None).unwrap(), b"payload");
        assert!(!vault.encrypted_on_disk("docs/ab/x.docs").unwrap());

        let stored = vault.store(b"hello", "docx", None).unwrap();
        assert_eq!(stored.bytes, 5);
        assert_eq!(stored.sha256, matn_domain::sha256_hex(b"hello"));
        assert_eq!(stored.uuid.len(), 32);
        assert!(matn_domain::vault_names::generated_name_is_opaque(
            &stored.rel_path
        ));
        assert!(stored
            .rel_path
            .starts_with(&format!("docx/{}/", &stored.uuid[..2])));
        assert_eq!(vault.read(&stored.rel_path, None).unwrap(), b"hello");

        let usage = vault.usage().unwrap();
        assert_eq!(usage.files, 2);
        assert!(usage.bytes >= 5);
        let inv = vault.inventory().unwrap();
        assert_eq!(inv.files, 2);
        assert_eq!(inv.plaintext.len(), 2);
        assert!(!inv.encrypted);

        assert!(vault.delete("docs/ab/x.docs").unwrap());
        assert!(!vault.delete("docs/ab/x.docs").unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn traversal_rejected() {
        let root = test_root("escape");
        let vault = Vault::plain(&root).unwrap();
        for bad in [
            "../escape",
            "/abs/path",
            "a//b",
            "a/./b",
            "..\\win",
            "",
            "a/../b",
        ] {
            assert!(vault.path(bad).is_err(), "path {bad:?} must be rejected");
            assert!(
                vault.put(bad, b"x", None).is_err(),
                "put {bad:?} must be rejected"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sealed_roundtrip_and_aad_binding() {
        let root = test_root("sealed");
        let dek: Vec<u8> = (0..32u8).collect();
        let vault = Vault::sealed(&root, dek.clone()).unwrap();
        let stored = vault.store("عقد سري".as_bytes(), "docx", None).unwrap();
        assert!(vault.encrypted_on_disk(&stored.rel_path).unwrap());
        assert_eq!(
            vault.read(&stored.rel_path, None).unwrap(),
            "عقد سري".as_bytes()
        );
        let inv = vault.inventory().unwrap();
        assert!(inv.encrypted);
        assert!(inv.plaintext.is_empty());

        // Wrong key cannot open.
        let wrong = Vault::sealed(&root, vec![9u8; 32]).unwrap();
        assert!(wrong.read(&stored.rel_path, None).is_err());

        // Moving the file to another path breaks the AAD binding.
        let moved_rel = "docx/zz/moved.docx";
        let bytes = std::fs::read(vault.path(&stored.rel_path).unwrap()).unwrap();
        let moved_path = vault.path(moved_rel).unwrap();
        std::fs::create_dir_all(moved_path.parent().unwrap()).unwrap();
        std::fs::write(&moved_path, &bytes).unwrap();
        assert!(
            vault.read(moved_rel, None).is_err(),
            "relocated sealed file must not open"
        );

        // Plain vault cannot read sealed content.
        let plain = Vault::plain(&root).unwrap();
        assert!(plain.read(&stored.rel_path, None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn locked_vault_refuses_writes() {
        let root = test_root("locked");
        let vault = Vault::locked(&root).unwrap();
        let err = vault.put("docs/ab/x.docs", b"x", None).unwrap_err();
        assert!(matches!(err, StorageError::Locked(_)), "got {err:?}");
        assert!(
            !root.join("docs/ab/x.docs").exists(),
            "no orphan file may be created"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_aad_migrates_to_canonical() {
        let root = test_root("legacy");
        let dek: Vec<u8> = (0..32u8).collect();
        let vault = Vault::sealed(&root, dek.clone()).unwrap();
        // File sealed with the legacy top-component AAD ("docs").
        let rel = "docs/ab/legacy.docs";
        let blob = seal_with_nonce(&dek, &[7u8; 12], "قديم".as_bytes(), b"docs").unwrap();
        let path = vault.path(rel).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &blob).unwrap();

        assert_eq!(vault.read(rel, None).unwrap(), "قديم".as_bytes());
        // Re-sealed under the canonical path AAD during read.
        let after = std::fs::read(&path).unwrap();
        assert_eq!(
            crate::crypto::open_sealed(&dek, &after, &aad_for(rel)).unwrap(),
            "قديم".as_bytes()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reencrypt_all_seals_plain_files() {
        let root = test_root("reencrypt");
        let dek: Vec<u8> = (3..35u8).collect();
        let plain = Vault::plain(&root).unwrap();
        plain.put("docs/ab/a.docs", b"one", None).unwrap();

        let sealed_vault = Vault::sealed(&root, dek.clone()).unwrap();
        assert_eq!(sealed_vault.reencrypt_all().unwrap(), 1);
        assert_eq!(
            sealed_vault.reencrypt_all().unwrap(),
            0,
            "second pass is a no-op"
        );
        assert_eq!(sealed_vault.read("docs/ab/a.docs", None).unwrap(), b"one");

        let locked = Vault::locked(&root).unwrap();
        assert!(locked.reencrypt_all().is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
