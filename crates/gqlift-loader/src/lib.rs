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

#[doc(hidden)]
pub use gqlift_loader_derive::LoaderSet as __LoaderSet;
#[doc(hidden)]
pub use source::__serve_fields;

pub use driver::{DriverId, Progress, drive, drive_with};
pub use error::{LoadError, LoadResult};
pub use handles::{Loaded, Projected};
pub use loader::{KeyRef, Loader};
pub use rows::{rows, rows_unpin, try_rows};
pub use source::{MapContext, MappedLoader, Serve, Source, SourceRows};

#[cfg(test)]
mod tests;
