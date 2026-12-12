//! The chat screen (specs/06, concept B «Ход работы»; ARCHITECTURE §6.15).
//! Ownership (ARCHITECTURE §3.2): `transcript, blocks, trace, cards, code` → SageChatView;
//! `panel, header, composer, dock, rail, mentions, slash` → SageChatPanel.

// SageChatView
pub mod blocks;
pub mod cards;
pub mod code;
pub mod trace;
pub mod transcript;

// SageChatPanel
pub mod composer;
pub mod dock;
pub mod header;
pub mod mentions;
pub mod panel;
pub mod rail;
pub mod slash;
