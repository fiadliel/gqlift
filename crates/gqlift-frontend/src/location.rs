//! Position lookup for parsed operations and schema annotations.

use std::collections::HashMap;

use apollo_compiler::parser::{FileId, SourceMap, SourceSpan};

use crate::Location;

// Bound the rescan for out-of-order fragment visits without retaining a
// position per token or line. Block starts round down to a UTF-8 boundary.
const BLOCK: usize = 128;

/// A source map with lazily indexed one-based GraphQL positions.
/// The text stays in Apollo and the index lives only during collection.
pub struct Locations<'a> {
    sources: &'a SourceMap,
    first: Option<(FileId, Cursor<'a>)>,
    others: HashMap<FileId, Cursor<'a>>,
}

impl<'a> Locations<'a> {
    /// Start with no indexed files.
    #[must_use]
    pub fn new(sources: &'a SourceMap) -> Self {
        Self {
            sources,
            first: None,
            others: HashMap::new(),
        }
    }

    /// Resolve a field or directive token, counting Unicode scalar values.
    pub fn get(&mut self, span: SourceSpan) -> Option<Location> {
        let file = span.file_id();
        if self.first.is_none() {
            self.first = Some((file, Cursor::new(self.sources.get(&file)?.source_text())));
        }
        let (first, cursor) = self.first.as_mut()?;
        if file == *first {
            return cursor.at(span.offset());
        }
        let text = self.sources.get(&file)?.source_text();
        self.others
            .entry(file)
            .or_insert_with(|| Cursor::new(text))
            .at(span.offset())
    }
}

const ORIGIN: Location = Location { line: 1, column: 1 };

/// Incremental position lookup within a single source file.
pub struct Cursor<'a> {
    text: &'a str,
    offset: usize,
    position: Location,
    starts: Vec<Location>,
}

impl<'a> Cursor<'a> {
    /// Start at the first byte of this file.
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            offset: 0,
            position: ORIGIN,
            starts: Vec::new(),
        }
    }

    /// Return the one-based position at a UTF-8 byte boundary.
    pub fn at(&mut self, offset: usize) -> Option<Location> {
        if !self.text.is_char_boundary(offset) {
            return None;
        }
        let block = offset / BLOCK;
        // Continue from the preceding token on the common forward path.
        // On jumps, resume from the nearest already indexed block.
        let indexed = block.min(self.starts.len());
        let start = self.text.floor_char_boundary(indexed * BLOCK);
        if offset < self.offset || start > self.offset {
            self.offset = start;
            self.position = if indexed == 0 {
                ORIGIN
            } else {
                self.starts[indexed - 1]
            };
        }
        while self.starts.len() < block {
            self.advance(
                self.text
                    .floor_char_boundary((self.starts.len() + 1) * BLOCK),
            );
            self.starts.push(self.position);
        }
        self.advance(offset);
        Some(self.position)
    }

    fn advance(&mut self, end: usize) {
        let bytes = self.text.as_bytes();
        let mut line_start = self.offset;
        for (i, &byte) in bytes[self.offset..end].iter().enumerate() {
            if matches!(byte, b'\n' | b'\r') {
                let at = self.offset + i;
                // CRLF may straddle a checkpoint.
                if byte != b'\n' || at == 0 || bytes[at - 1] != b'\r' {
                    self.position.line += 1;
                }
                line_start = at + 1;
            }
        }
        if line_start != self.offset {
            self.position.column = 1;
        }
        let tail = &self.text[line_start..end];
        self.position.column += if tail.is_ascii() {
            tail.len()
        } else {
            tail.chars().count()
        };
        self.offset = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect;
    use apollo_compiler::{ExecutableDocument, Schema};

    #[test]
    fn positions_survive_split_crlf_utf8_and_backwards_fragment_visits() {
        let schema =
            Schema::parse_and_validate("type Query { a(s: String): Int }", "schema").unwrap();
        let mut text = "{ ...F ".to_owned();
        text.push_str(&" ".repeat(BLOCK - 1 - text.len()));
        assert_eq!(text.len(), BLOCK - 1);
        text.push_str("\r\n a(s: \"");
        text.push_str(&" ".repeat(2 * BLOCK - 1 - text.len()));
        text.push_str("🦀é\") x: a\ry: a\n} fragment F on Query { z: a }");
        let document = ExecutableDocument::parse_and_validate(&schema, &text, "query").unwrap();
        let operation = document.operations.iter().next().unwrap();
        let sets = [collect::ConditionalSet::root(&operation.selection_set)];
        let mut index = Locations::new(&document.sources);
        let fields =
            collect::fields_with_locations(&schema, &document, &sets, "Query", Some(&mut index))
                .unwrap();
        let x = text
            .split_once('\n')
            .unwrap()
            .1
            .split_once("x:")
            .unwrap()
            .0
            .chars()
            .count()
            + 1;
        assert_eq!(
            fields
                .iter()
                .map(|field| field.locations[0])
                .collect::<Vec<_>>(),
            [
                Location {
                    line: 4,
                    column: 25
                },
                Location { line: 2, column: 2 },
                Location { line: 2, column: x },
                Location { line: 3, column: 1 },
            ]
        );
        let unlocated =
            collect::fields_without_locations(&schema, &document, &sets, "Query").unwrap();
        assert_eq!(unlocated.len(), fields.len());
        assert!(unlocated.iter().all(|field| {
            field.locations.is_empty()
                && field
                    .occurrences
                    .iter()
                    .all(|occurrence| occurrence.location.is_none())
        }));
    }
}
