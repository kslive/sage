//! Screens and shell views (ARCHITECTURE.md §3.2 module ownership). Each screen owner adds its own
//! `pub mod <name>;` line here when its module lands; SageShell owns this file's shell entries.

pub mod settings;

pub mod editor;
pub mod search;
pub mod voice;
pub mod shell;
pub mod shell_preview;
pub mod sidebar;
pub mod titlebar;
pub mod toasts;
pub mod tray;
pub mod chat;
pub mod engine_switcher;
pub mod onboarding;
pub mod whats_new;
