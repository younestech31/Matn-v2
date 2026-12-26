//! Cross-platform OS secret storage for Matn automatic vault recovery.
//!
//! Secrets are never passed in process arguments or written to ordinary files:
//! Windows uses Credential Manager + DPAPI, macOS uses Keychain, and Linux uses
//! Secret Service through secret-tool. The account identifier is an opaque
//! 32-character lowercase hexadecimal value stored separately in SQLite.

use std::fmt;
use std::process::{Child, Output};
use std::time::{Duration, Instant};

const SERVICE: &str = "matn-auto-vault-v1";
const MAX_SECRET_BYTES: usize = 4096;
const DPAPI_PREFIX: &[u8] = b"dpapi1:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretStoreError(String);

impl SecretStoreError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for SecretStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SecretStoreError {}

pub type SecretResult<T> = std::result::Result<T, SecretStoreError>;

fn wait_with_timeout(mut child: Child, operation: &str) -> SecretResult<Output> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|_| SecretStoreError::new(operation));
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SecretStoreError::new(operation));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SecretStoreError::new(operation));
            }
        }
    }
}

fn validate_account(account: &str) -> SecretResult<()> {
    if account.len() != 32
        || !account
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(SecretStoreError::new("معرّف مخزن الأسرار غير صالح"));
    }
    Ok(())
}

fn validate_secret(value: &str) -> SecretResult<()> {
    if value.is_empty() {
        return Err(SecretStoreError::new("لا يمكن تخزين سر فارغ"));
    }
    if value.len() > MAX_SECRET_BYTES {
        return Err(SecretStoreError::new("السر يتجاوز الحد الأقصى المسموح"));
    }
    Ok(())
}

/// Generate an account ID in the same UUID-hex shape as the reference engine.
pub fn new_id() -> String {
    use rand::RngCore;

    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Store and immediately read back the value to prove that the OS backend works.
pub fn store(account: &str, value: &str) -> SecretResult<()> {
    validate_account(account)?;
    validate_secret(value)?;

    #[cfg(target_os = "windows")]
    windows_backend::store(account, value)?;

    #[cfg(target_os = "macos")]
    macos_backend::store(account, value)?;

    #[cfg(target_os = "linux")]
    linux_backend::store(account, value)?;

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    return Err(SecretStoreError::new(
        "مخزن أسرار النظام غير مدعوم على هذه المنصة",
    ));

    if load(account)? != value {
        return Err(SecretStoreError::new("تعذّر التحقق من تخزين مفتاح المكتب"));
    }
    Ok(())
}

/// Load a secret from the OS store. A configured but unavailable store is an error;
/// callers must never fall back to plaintext when vault encryption is enabled.
pub fn load(account: &str) -> SecretResult<String> {
    validate_account(account)?;

    #[cfg(target_os = "windows")]
    {
        return windows_backend::load(account);
    }

    #[cfg(target_os = "macos")]
    {
        return macos_backend::load(account);
    }

    #[cfg(target_os = "linux")]
    {
        return linux_backend::load(account);
    }

    #[allow(unreachable_code)]
    Err(SecretStoreError::new(
        "مخزن أسرار النظام غير مدعوم على هذه المنصة",
    ))
}

/// Delete one credential. This is intended for rollback/cleanup only; it does not
/// disable database encryption or remove the auto-vault settings from SQLite.
pub fn delete(account: &str) -> SecretResult<bool> {
    validate_account(account)?;

    #[cfg(target_os = "windows")]
    {
        return windows_backend::delete(account);
    }

    #[cfg(target_os = "macos")]
    {
        return macos_backend::delete(account);
    }

    #[cfg(target_os = "linux")]
    {
        return linux_backend::delete(account);
    }

    #[allow(unreachable_code)]
    Err(SecretStoreError::new(
        "مخزن أسرار النظام غير مدعوم على هذه المنصة",
    ))
}

#[cfg(target_os = "linux")]
mod linux_backend {
    use super::{SecretResult, SecretStoreError, SERVICE};
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn run(args: &[String], input: Option<&str>) -> SecretResult<String> {
        let executable = std::env::var_os("PATH")
            .and_then(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join("secret-tool"))
                    .find(|candidate| candidate.is_file())
            })
            .ok_or_else(|| SecretStoreError::new("مخزن أسرار النظام غير متاح"))?;

        let mut child = Command::new(executable)
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| SecretStoreError::new("تعذّر الاتصال بمخزن أسرار النظام"))?;

        if let Some(secret) = input {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| SecretStoreError::new("تعذّر فتح قناة مخزن الأسرار"))?;
            stdin
                .write_all(secret.as_bytes())
                .map_err(|_| SecretStoreError::new("تعذّر إرسال السر إلى مخزن النظام"))?;
        }

        let output = super::wait_with_timeout(
            child,
            "انتهت مهلة الاتصال بمخزن أسرار النظام",
        )?;
        if !output.status.success() {
            return Err(SecretStoreError::new("تعذّر استخدام مخزن أسرار النظام"));
        }

        String::from_utf8(output.stdout)
            .map(|text| text.trim_end_matches('\n').to_string())
            .map_err(|_| SecretStoreError::new("استجابة مخزن الأسرار ليست UTF-8 صالحًا"))
    }

    fn attributes(account: &str) -> Vec<String> {
        vec![
            "service".to_string(),
            SERVICE.to_string(),
            "account".to_string(),
            account.to_string(),
        ]
    }

    pub(super) fn store(account: &str, value: &str) -> SecretResult<()> {
        let mut args = vec![
            "store".to_string(),
            "--label=Matn automatic vault recovery".to_string(),
        ];
        args.extend(attributes(account));
        run(&args, Some(value)).map(|_| ())
    }

    pub(super) fn load(account: &str) -> SecretResult<String> {
        let mut args = vec!["lookup".to_string()];
        args.extend(attributes(account));
        let value = run(&args, None)?;
        if value.is_empty() {
            return Err(SecretStoreError::new(
                "مفتاح المكتب غير موجود في مخزن النظام",
            ));
        }
        Ok(value)
    }

    pub(super) fn delete(account: &str) -> SecretResult<bool> {
        let mut args = vec!["clear".to_string()];
        args.extend(attributes(account));
        run(&args, None).map(|_| true)
    }
}

#[cfg(target_os = "macos")]
mod macos_backend {
    use super::{SecretResult, SecretStoreError, SERVICE};
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn quote(value: &str) -> String {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn run(script: &str) -> SecretResult<String> {
        let mut child = Command::new("security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| SecretStoreError::new("مخزن أسرار macOS غير متاح"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| SecretStoreError::new("تعذّر فتح قناة Keychain"))?;
        stdin
            .write_all(script.as_bytes())
            .map_err(|_| SecretStoreError::new("تعذّر إرسال الطلب إلى Keychain"))?;
        drop(stdin);

        let output = super::wait_with_timeout(child, "انتهت مهلة الاتصال بـ Keychain")?;
        if !output.status.success() {
            return Err(SecretStoreError::new("تعذّر استخدام مخزن أسرار macOS"));
        }
        String::from_utf8(output.stdout)
            .map(|text| text.trim().to_string())
            .map_err(|_| SecretStoreError::new("استجابة Keychain ليست UTF-8 صالحة"))
    }

    pub(super) fn store(account: &str, value: &str) -> SecretResult<()> {
        let script = format!(
            "add-generic-password -U -s {} -a {} -w {}\n",
            quote(SERVICE),
            quote(account),
            quote(value)
        );
        run(&script).map(|_| ())
    }

    pub(super) fn load(account: &str) -> SecretResult<String> {
        let script = format!(
            "find-generic-password -w -s {} -a {}\n",
            quote(SERVICE),
            quote(account)
        );
        let value = run(&script)?;
        if value.is_empty() {
            return Err(SecretStoreError::new("مفتاح المكتب غير موجود في Keychain"));
        }
        Ok(value)
    }

    pub(super) fn delete(account: &str) -> SecretResult<bool> {
        let script = format!(
            "delete-generic-password -s {} -a {}\n",
            quote(SERVICE),
            quote(account)
        );
        run(&script).map(|_| true)
    }
}

#[cfg(target_os = "windows")]
mod windows_backend {
    use super::{SecretResult, SecretStoreError, DPAPI_PREFIX, SERVICE};
    use crate::crypto::{b64_decode, b64_encode};
    use std::ffi::c_void;
    use std::ptr;
    use std::slice;

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x4;
    const ERROR_NOT_FOUND: u32 = 1168;
    const MAX_CREDENTIAL_BLOB: usize = 5 * 1024;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        kind: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: FileTime,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut c_void,
        target_alias: *mut u16,
        username: *mut u16,
    }

    #[repr(C)]
    struct DataBlob {
        size: u32,
        data: *mut u8,
    }

    #[link(name = "Advapi32")]
    extern "system" {
        fn CredWriteW(credential: *const CredentialW, flags: u32) -> i32;
        fn CredReadW(
            target_name: *const u16,
            kind: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredDeleteW(target_name: *const u16, kind: u32, flags: u32) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    #[link(name = "Crypt32")]
    extern "system" {
        fn CryptProtectData(
            input: *const DataBlob,
            description: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const DataBlob,
            description: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "Kernel32")]
    extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn target(account: &str) -> Vec<u16> {
        wide(&format!("{SERVICE}:{account}"))
    }

    fn dpapi_protect(raw: &[u8]) -> SecretResult<Vec<u8>> {
        if raw.is_empty() {
            return Err(SecretStoreError::new("لا يمكن تشفير سر فارغ"));
        }
        let input = DataBlob {
            size: raw.len() as u32,
            data: raw.as_ptr() as *mut u8,
        };
        let description = wide("Matn Vault Key");
        let mut output = DataBlob {
            size: 0,
            data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                description.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(SecretStoreError::new("تعذّر تشفير مفتاح المكتب عبر DPAPI"));
        }
        if output.data.is_null() || output.size == 0 {
            if !output.data.is_null() {
                unsafe {
                    LocalFree(output.data.cast());
                }
            }
            return Err(SecretStoreError::new("استجابة DPAPI المشفّرة فارغة"));
        }
        let sealed = unsafe { slice::from_raw_parts(output.data, output.size as usize).to_vec() };
        unsafe {
            if !output.data.is_null() {
                LocalFree(output.data.cast());
            }
        }
        let mut result = DPAPI_PREFIX.to_vec();
        result.extend_from_slice(b64_encode(&sealed).as_bytes());
        Ok(result)
    }

    fn dpapi_unprotect(raw: &[u8]) -> SecretResult<Vec<u8>> {
        if !raw.starts_with(DPAPI_PREFIX) {
            return Ok(raw.to_vec());
        }
        let encoded = std::str::from_utf8(&raw[DPAPI_PREFIX.len()..])
            .map_err(|_| SecretStoreError::new("بيانات DPAPI المخزنة تالفة"))?;
        let sealed =
            b64_decode(encoded).map_err(|_| SecretStoreError::new("بيانات DPAPI المخزنة تالفة"))?;
        if sealed.is_empty() {
            return Err(SecretStoreError::new("بيانات DPAPI المخزنة فارغة"));
        }
        let input = DataBlob {
            size: sealed.len() as u32,
            data: sealed.as_ptr() as *mut u8,
        };
        let mut description: *mut u16 = ptr::null_mut();
        let mut output = DataBlob {
            size: 0,
            data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                &mut description,
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(SecretStoreError::new("تعذّر فك مفتاح المكتب عبر DPAPI"));
        }
        if output.data.is_null() || output.size == 0 {
            unsafe {
                if !output.data.is_null() {
                    LocalFree(output.data.cast());
                }
                if !description.is_null() {
                    LocalFree(description.cast());
                }
            }
            return Err(SecretStoreError::new("استجابة DPAPI المفكوكة فارغة"));
        }
        let plain = unsafe { slice::from_raw_parts(output.data, output.size as usize).to_vec() };
        unsafe {
            if !output.data.is_null() {
                LocalFree(output.data.cast());
            }
            if !description.is_null() {
                LocalFree(description.cast());
            }
        }
        Ok(plain)
    }

    pub(super) fn store(account: &str, value: &str) -> SecretResult<()> {
        let sealed = dpapi_protect(value.as_bytes())?;
        if sealed.len() > MAX_CREDENTIAL_BLOB {
            return Err(SecretStoreError::new(
                "بيانات مفتاح المكتب أكبر من حد Windows Credential Manager",
            ));
        }
        let target_name = target(account);
        let comment = wide("Matn automatic vault recovery key (DPAPI sealed)");
        let username = wide(account);
        let mut blob = sealed;
        let credential = CredentialW {
            flags: 0,
            kind: CRED_TYPE_GENERIC,
            target_name: target_name.as_ptr() as *mut u16,
            comment: comment.as_ptr() as *mut u16,
            last_written: FileTime { low: 0, high: 0 },
            credential_blob_size: blob.len() as u32,
            credential_blob: blob.as_mut_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null_mut(),
            username: username.as_ptr() as *mut u16,
        };
        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            return Err(SecretStoreError::new(
                "تعذّر حفظ المفتاح في Windows Credential Manager",
            ));
        }
        Ok(())
    }

    pub(super) fn load(account: &str) -> SecretResult<String> {
        let target_name = target(account);
        let mut credential: *mut CredentialW = ptr::null_mut();
        let ok = unsafe { CredReadW(target_name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 || credential.is_null() {
            return Err(SecretStoreError::new(
                "مفتاح المكتب غير موجود في مخزن Windows",
            ));
        }

        let raw = unsafe {
            let item = &*credential;
            if item.credential_blob.is_null()
                || item.credential_blob_size == 0
                || item.credential_blob_size as usize > MAX_CREDENTIAL_BLOB
            {
                CredFree(credential.cast());
                return Err(SecretStoreError::new(
                    "بيانات مفتاح المكتب غير صالحة في مخزن Windows",
                ));
            }
            slice::from_raw_parts(item.credential_blob, item.credential_blob_size as usize).to_vec()
        };
        unsafe { CredFree(credential.cast()) };

        let plain = dpapi_unprotect(&raw)?;
        String::from_utf8(plain)
            .map_err(|_| SecretStoreError::new("مفتاح المكتب المخزن ليس UTF-8 صالحًا"))
    }

    pub(super) fn delete(account: &str) -> SecretResult<bool> {
        let target_name = target(account);
        let ok = unsafe { CredDeleteW(target_name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            return Ok(true);
        }
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(false);
        }
        Err(SecretStoreError::new(
            "تعذّر حذف مفتاح المكتب من Windows Credential Manager",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_account_ids_match_the_reference_shape() {
        let id = new_id();
        assert_eq!(id.len(), 32);
        assert!(id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(id.as_bytes()[12], b'4');
        assert!(matches!(id.as_bytes()[16], b'8' | b'9' | b'a' | b'b'));
    }

    #[test]
    fn account_ids_are_strictly_validated() {
        assert!(validate_account("0123456789abcdef0123456789abcdef").is_ok());
        assert!(validate_account("0123456789ABCDEF0123456789ABCDEF").is_err());
        assert!(validate_account("not-an-account").is_err());
    }

    #[test]
    fn secrets_must_be_bounded_and_nonempty() {
        assert!(validate_secret("recovery-key").is_ok());
        assert!(validate_secret("").is_err());
        assert!(validate_secret(&"x".repeat(MAX_SECRET_BYTES + 1)).is_err());
    }
}
