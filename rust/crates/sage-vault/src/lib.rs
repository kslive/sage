//! Vault access (ARCHITECTURE §6.2; specs/05 §5.2, §5.6, §5.8): the canonical vault-relative path type,
//! the immutable tree snapshot, sandboxed atomic file operations (VaultService.swift), the FSEvents
//! watcher (VaultWatcher.swift), git over the system CLI (GitService.swift) and the search index
//! (`search`, owner SageSearch). All blocking I/O runs off the main thread.

mod atomic;
mod collate;
mod error;
mod etag;
mod events;
pub mod git;
mod main_io;
mod relpath;
pub mod search;
mod trash;
mod tree;
mod vault;

pub use error::VaultError;
pub use etag::{Etag, NoteText};
pub use events::{Listener, Subscription, VaultEvent};
pub use git::{GitError, GitEvent, GitService, TokenSource};
pub use main_io::forbid_main_thread_io;
pub use relpath::{MAX_SEGMENT_BYTES, RelPath};
pub use tree::{Node, NodeId, NodeKind, TreeSnapshot};
pub use vault::{TrashPolicy, Trashed, Vault, VaultOptions, WATCH_LATENCY};
