//! Storage errors (mirror the reference's RuntimeError/LockedError split).

use std::fmt;

#[derive(Debug)]
pub enum StorageError {
    Sql(rusqlite::Error),
    /// Migration left foreign-key violations (first three reported).
    ForeignKeyCheck(String),
    /// Audit append refused because the vault is locked.
    Locked(String),
    /// Anything else that must surface with its Arabic message intact.
    Message(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Sql(e) => write!(f, "{e}"),
            StorageError::ForeignKeyCheck(m) => {
                write!(f, "ترحيل غير سليم: مخالفات مفاتيح أجنبية: {m}")
            }
            StorageError::Locked(m) => write!(f, "{m}"),
            StorageError::Message(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StorageError::Sql(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(e: rusqlite::Error) -> Self {
        StorageError::Sql(e)
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;
