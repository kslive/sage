//! Typed vault errors. `Display` is English for logs and model-facing tool text; the UI maps the
//! variant to a localized string (sage-core `vault.error.*` keys) — no hard-coded Russian (1.x quirk).

use std::fmt;
use std::io;

use crate::{Etag, RelPath};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// The string is not a valid vault-relative path (`..`, NUL, over-long segment).
    InvalidPath(String),
    /// Resolution left the vault root (symlink escape, dangling symlink, path not under the root).
    OutsideVault,
    /// A file or folder name that cannot be used (`""`, `.`, `..`, extension with separators).
    InvalidName(String),
    NotFound(RelPath),
    /// A folder was required.
    NotAFolder(RelPath),
    /// A file was required (the path is a folder).
    IsAFolder(RelPath),
    /// The note is not valid UTF-8 (never panics, never lossy-decodes).
    NotUtf8(RelPath),
    /// Optimistic concurrency: the file changed since the caller read it.
    StaleEtag { current: Etag },
    /// Rename target exists (1.x "Имя уже занято", VaultService.swift:118).
    NameTaken(RelPath),
    /// Move / exclusive create target exists (1.x "Файл уже существует", VaultService.swift:131).
    Exists(RelPath),
    /// A folder cannot be moved into itself or its own subtree.
    MoveIntoItself(RelPath),
    /// `remove_empty_dir` on a folder with entries.
    NotEmpty(RelPath),
    /// The operation is not allowed on the vault root.
    RootNotAllowed,
    /// The vault folder itself is gone (unmounted, deleted, renamed).
    RootMissing,
    Io { path: Option<RelPath>, kind: io::ErrorKind, message: String },
}

impl VaultError {
    pub(crate) fn io(path: Option<&RelPath>, e: io::Error) -> VaultError {
        VaultError::Io { path: path.cloned(), kind: e.kind(), message: e.to_string() }
    }

    /// Maps `NotFound` I/O errors to [`VaultError::NotFound`], everything else to `Io`.
    pub(crate) fn from_io(path: &RelPath, e: io::Error) -> VaultError {
        match e.kind() {
            io::ErrorKind::NotFound => VaultError::NotFound(path.clone()),
            io::ErrorKind::IsADirectory => VaultError::IsAFolder(path.clone()),
            io::ErrorKind::NotADirectory => VaultError::NotAFolder(path.clone()),
            _ => VaultError::io(Some(path), e),
        }
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::InvalidPath(m) => write!(f, "invalid path: {m}"),
            VaultError::OutsideVault => f.write_str("path is outside the vault"),
            VaultError::InvalidName(n) => write!(f, "invalid name: {n:?}"),
            VaultError::NotFound(p) => write!(f, "not found: {p}"),
            VaultError::NotAFolder(p) => write!(f, "not a folder: {p}"),
            VaultError::IsAFolder(p) => write!(f, "is a folder: {p}"),
            VaultError::NotUtf8(p) => write!(f, "not UTF-8 text: {p}"),
            VaultError::StaleEtag { current } => write!(f, "file changed since it was read (etag now {current})"),
            VaultError::NameTaken(p) => write!(f, "name already taken: {p}"),
            VaultError::Exists(p) => write!(f, "already exists: {p}"),
            VaultError::MoveIntoItself(p) => write!(f, "cannot move a folder into itself: {p}"),
            VaultError::NotEmpty(p) => write!(f, "folder is not empty: {p}"),
            VaultError::RootNotAllowed => f.write_str("not allowed on the vault root"),
            VaultError::RootMissing => f.write_str("the vault folder is missing"),
            VaultError::Io { path: Some(p), message, .. } => write!(f, "I/O error at {p}: {message}"),
            VaultError::Io { path: None, message, .. } => write!(f, "I/O error: {message}"),
        }
    }
}

impl std::error::Error for VaultError {}
