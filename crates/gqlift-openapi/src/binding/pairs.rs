//! Borrow HTTP parameter pairs without constructing an intermediate vector.

use compact_str::CompactString;

/// URL-decoded HTTP pairs borrowed directly from the caller's storage.
#[derive(Clone, Copy)]
pub enum ParameterPairs<'a> {
    /// Pairs of borrowed strings.
    Borrowed(&'a [(&'a str, &'a str)]),
    /// Pairs of owned strings, as returned by HTTP extractors.
    Strings(&'a [(CompactString, CompactString)]),
}

impl Default for ParameterPairs<'_> {
    fn default() -> Self {
        Self::Borrowed(&[])
    }
}

impl<'a> From<&'a [(&'a str, &'a str)]> for ParameterPairs<'a> {
    fn from(pairs: &'a [(&'a str, &'a str)]) -> Self {
        Self::Borrowed(pairs)
    }
}

impl<'a, const N: usize> From<&'a [(&'a str, &'a str); N]> for ParameterPairs<'a> {
    fn from(pairs: &'a [(&'a str, &'a str); N]) -> Self {
        Self::Borrowed(pairs)
    }
}

impl<'a> From<&'a Vec<(&'a str, &'a str)>> for ParameterPairs<'a> {
    fn from(pairs: &'a Vec<(&'a str, &'a str)>) -> Self {
        Self::Borrowed(pairs)
    }
}

impl<'a> From<&'a [(CompactString, CompactString)]> for ParameterPairs<'a> {
    fn from(pairs: &'a [(CompactString, CompactString)]) -> Self {
        Self::Strings(pairs)
    }
}

impl<'a> ParameterPairs<'a> {
    pub(super) fn is_empty(self) -> bool {
        match self {
            Self::Borrowed(pairs) => pairs.is_empty(),
            Self::Strings(pairs) => pairs.is_empty(),
        }
    }

    pub(super) fn for_each(self, mut visit: impl FnMut(&'a str, &'a str)) {
        match self {
            Self::Borrowed(pairs) => {
                for &(name, value) in pairs {
                    visit(name, value);
                }
            }
            Self::Strings(pairs) => {
                for (name, value) in pairs {
                    visit(name, value);
                }
            }
        }
    }
}
