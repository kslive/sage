//! Headless agent evaluation (ARCHITECTURE.md §11.5, WORK.md W09): real runtime + internal tool layer,
//! scenarios × engines, reports with paths and metrics only. See `API.md`.

pub mod checks;
pub mod driver;
#[cfg(feature = "runtime")]
pub mod drivers;
pub mod guard;
#[cfg(feature = "runtime")]
pub mod live;
pub mod metrics;
pub mod oracle;
pub mod replica;
pub mod report;
pub mod runner;
pub mod scenario;
pub mod shape;
pub mod trace;
pub mod util;
pub mod validate;
