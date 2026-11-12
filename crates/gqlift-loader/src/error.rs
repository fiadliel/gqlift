//! Backend and loader lifecycle failures.

use std::sync::Arc;

/// An error from a backend or the operation-owned loader lifecycle.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError<E> {
    /// A batch or per-key backend failure, shared by cached consumers.
    Backend(Arc<E>),
    /// The backend omitted a requested key.
    MissingRecord,
    /// The load's driver ended before publishing its outcome.
    Cancelled,
    /// The loader was used outside its supported driver lifecycle.
    Misuse(&'static str),
}

impl<E> Clone for LoadError<E> {
    fn clone(&self) -> Self {
        match self {
            Self::Backend(error) => Self::Backend(Arc::clone(error)),
            Self::MissingRecord => Self::MissingRecord,
            Self::Cancelled => Self::Cancelled,
            Self::Misuse(message) => Self::Misuse(message),
        }
    }
}

impl<E: std::fmt::Display> std::fmt::Display for LoadError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(error) => error.fmt(f),
            Self::MissingRecord => f.write_str("the requested record was not found"),
            Self::Cancelled => f.write_str("the request was cancelled"),
            Self::Misuse(message) => f.write_str(message),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for LoadError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Backend(error) => Some(error.as_ref()),
            Self::MissingRecord | Self::Cancelled | Self::Misuse(_) => None,
        }
    }
}

/// A load outcome, distinguishing backend failures from loader failures.
pub type LoadResult<T, E> = Result<T, LoadError<E>>;

pub(crate) fn no_driver_error<E>(ever_bound: bool) -> LoadError<E> {
    if ever_bound {
        LoadError::Cancelled
    } else {
        LoadError::Misuse("an uncached load requires an active driver")
    }
}
