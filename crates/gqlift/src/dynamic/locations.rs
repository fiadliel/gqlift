//! Query offsets stay in collection order until an error or explicit plan
//! inspection needs line and column numbers. Synthetic adapters provide
//! their own positions and never need a source file.

use std::sync::Arc;

use crate::Location;

#[derive(Clone)]
pub(crate) enum FieldLocations {
    Known(Arc<[Location]>),
    #[cfg(feature = "interpreter")]
    Single(Arc<QueryPositions>, usize),
    #[cfg(feature = "interpreter")]
    Merged(Arc<QueryPositions>, Arc<[usize]>),
}

impl FieldLocations {
    // Indices already exclude inactive and repeated fragment visits. Keep
    // directive binding and error locations in the same collection order.
    #[cfg(feature = "operation-directives")]
    pub(super) fn indices(&self) -> &[usize] {
        match self {
            Self::Known(_) => &[],
            #[cfg(feature = "interpreter")]
            Self::Single(_, index) => std::slice::from_ref(index),
            #[cfg(feature = "interpreter")]
            Self::Merged(_, indices) => indices,
        }
    }

    // Repeated fragment spreads can contribute the same token under different
    // guards. Deduplicate only active occurrences and preserve traversal order.
    #[cfg(feature = "interpreter")]
    pub(super) fn merged(query: &Arc<QueryPositions>, mut indices: Vec<usize>) -> Self {
        indices.dedup_by_key(|i| query.offsets[*i]);
        // In source order, only adjacent offsets could have been equal.
        if indices.len() > 2 && !indices.is_sorted_by_key(|&i| query.offsets[i]) {
            let mut seen = std::collections::HashSet::new();
            indices.retain(|&i| seen.insert(query.offsets[i]));
        }
        match indices.as_slice() {
            [index] => Self::Single(Arc::clone(query), *index),
            _ => Self::Merged(Arc::clone(query), indices.into()),
        }
    }

    pub(crate) fn resolve(&self) -> Vec<Location> {
        match self {
            Self::Known(positions) => positions.to_vec(),
            #[cfg(feature = "interpreter")]
            Self::Single(query, index) => vec![query.positions()[*index]],
            #[cfg(feature = "interpreter")]
            Self::Merged(query, indices) => {
                let positions = query.positions();
                indices.iter().map(|&i| positions[i]).collect()
            }
        }
    }
}

#[cfg(feature = "interpreter")]
pub(crate) struct QueryPositions {
    file: Arc<apollo_compiler::parser::SourceFile>,
    offsets: Vec<u32>,
    positions: std::sync::OnceLock<Vec<Location>>,
}

#[cfg(feature = "interpreter")]
impl std::fmt::Debug for QueryPositions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryPositions")
            .field("count", &self.offsets.len())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "interpreter")]
impl QueryPositions {
    pub(super) fn new(file: Arc<apollo_compiler::parser::SourceFile>, offsets: Vec<u32>) -> Self {
        Self {
            file,
            offsets,
            positions: std::sync::OnceLock::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_resolved(&self) -> bool {
        self.positions.get().is_some()
    }

    pub(super) fn positions(&self) -> &[Location] {
        self.positions.get_or_init(|| {
            let mut cursor = gqlift_frontend::LocationCursor::new(self.file.source_text());
            self.offsets
                .iter()
                .map(|&offset| {
                    cursor
                        .at(offset as usize)
                        .expect("parsed field boundary")
                        .into()
                })
                .collect()
        })
    }
}
