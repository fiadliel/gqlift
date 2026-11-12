#![doc = include_str!("../README.md")]

mod batch;
mod cache;
mod driver;
mod error;
mod handles;
mod loader;
mod request;
mod rows;
mod source;
mod waiters;

pub use driver::{DriverId, Progress, drive, drive_with};
pub use error::{LoadError, LoadResult};
pub use handles::{Loaded, Projected};
pub use loader::Loader;
pub use rows::{rows, rows_unpin, try_rows};
pub use source::{MapContext, Serve, Source, SourceRows};

#[cfg(test)]
mod tests;
