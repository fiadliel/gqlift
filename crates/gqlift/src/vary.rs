//! Additive request-header dependencies for response selection.

use std::{collections::BTreeSet, sync::Arc};

/// Validated request header names that can influence a response.
///
/// Names merge case-insensitively. The wildcard `*` absorbs all other names.
/// An empty value adds no dependencies. This value contains no HTTP header bytes;
/// transports merge it with their own dependencies when constructing headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vary {
    // None is the only empty state. Snapshots share names until a write.
    fields: Option<Arc<BTreeSet<String>>>,
}

impl Vary {
    /// Construct an empty dependency set without allocating.
    #[must_use]
    pub const fn new() -> Self {
        Self { fields: None }
    }

    /// Add one request header name, or `*` for unspecified request dependencies.
    ///
    /// # Errors
    /// Rejects empty names and bytes outside the HTTP field-name token grammar.
    /// Pass individual names, rather than a comma-separated header value.
    pub fn insert(&mut self, name: &str) -> Result<(), InvalidVaryField> {
        validate_field(name)?;
        if self.is_wildcard() {
            return Ok(());
        }
        if name == "*" {
            self.fields = None;
        }
        let name = name.to_ascii_lowercase();
        let fields = self.fields.get_or_insert_with(Arc::default);
        if !fields.contains(&name) {
            Arc::make_mut(fields).insert(name);
        }
        Ok(())
    }

    /// Union another validated dependency set into this one.
    pub fn merge(&mut self, other: &Self) {
        let Some(incoming) = &other.fields else {
            return;
        };
        if self.is_wildcard() {
            return;
        }
        match &mut self.fields {
            Some(fields) if !other.is_wildcard() => {
                if !incoming.is_subset(fields) {
                    Arc::make_mut(fields).extend(incoming.iter().cloned());
                }
            }
            _ => self.fields = Some(Arc::clone(incoming)),
        }
    }

    fn is_wildcard(&self) -> bool {
        self.fields
            .as_ref()
            .is_some_and(|fields| fields.contains("*"))
    }

    /// Whether no dependencies have been contributed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_none()
    }

    /// Normalized names in deterministic order, or the single wildcard `*`.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.fields
            .as_deref()
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

pub(crate) fn validate_field(name: &str) -> Result<(), InvalidVaryField> {
    if name.is_empty()
        || !name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(InvalidVaryField { name: name.into() });
    }
    Ok(())
}

/// A response dependency that is neither `*` nor an HTTP header name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidVaryField {
    /// Rejected name.
    pub name: String,
}

impl std::fmt::Display for InvalidVaryField {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "invalid Vary field name {:?}", self.name)
    }
}

impl std::error::Error for InvalidVaryField {}

#[diagnostic::do_not_recommend]
impl crate::error::ResolverErrorConversion for InvalidVaryField {
    fn into_resolver_error(self) -> crate::ResolverError {
        crate::ResolverError::builder()
            .message("Invalid response header dependency.")
            .code("invalid_vary_field")
            .source(self)
            .build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vary_snapshots_are_independent_after_insert_and_merge() {
        let policy = crate::ResponsePolicy::new();
        policy.vary("Accept").unwrap();
        let snapshot = policy.vary_fields();
        policy.vary("X-Tenant").unwrap();
        assert_eq!(snapshot.iter().collect::<Vec<_>>(), ["accept"]);
        let mut merged = Vary::new();
        merged.merge(&snapshot);
        merged.merge(&policy.vary_fields());
        assert_eq!(snapshot.iter().collect::<Vec<_>>(), ["accept"]);
        assert_eq!(merged.iter().collect::<Vec<_>>(), ["accept", "x-tenant"]);
        let mut wildcard = merged.clone();
        wildcard.insert("*").unwrap();
        assert_eq!(merged, policy.vary_fields());
        assert_eq!(wildcard.iter().collect::<Vec<_>>(), ["*"]);
    }

    #[test]
    fn invalid_vary_fields_keep_their_resolver_mapping_and_source() {
        fn add_dependency() -> crate::Result<()> {
            crate::ResponsePolicy::new().vary("bad name")?;
            Ok(())
        }
        let error = add_dependency().unwrap_err();
        assert_eq!(error.code(), Some("invalid_vary_field"));
        assert_eq!(error.message(), "Invalid response header dependency.");
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .is::<InvalidVaryField>()
        );
    }

    #[test]
    fn vary_union_is_order_independent_and_wildcard_absorbs() {
        let mut language = Vary::new();
        language.insert("Accept-Language").unwrap();
        language.insert("ACCEPT-language").unwrap();
        let mut tenant = Vary::new();
        tenant.insert("X-Tenant").unwrap();
        let mut any = Vary::new();
        any.insert("*").unwrap();
        for a in [Vary::new(), language.clone(), tenant.clone(), any.clone()] {
            let mut repeated = a.clone();
            repeated.merge(&a);
            assert_eq!(a, repeated);
            for b in [Vary::new(), language.clone(), tenant.clone(), any.clone()] {
                let mut ab = a.clone();
                ab.merge(&b);
                let mut ba = b.clone();
                ba.merge(&a);
                assert_eq!(ab, ba);
                for c in [Vary::new(), language.clone(), tenant.clone(), any.clone()] {
                    let mut left = ab.clone();
                    left.merge(&c);
                    let mut bc = b.clone();
                    bc.merge(&c);
                    let mut right = a.clone();
                    right.merge(&bc);
                    assert_eq!(left, right);
                }
            }
        }
        language.merge(&tenant);
        assert_eq!(
            language.iter().collect::<Vec<_>>(),
            ["accept-language", "x-tenant"]
        );
        language.merge(&any);
        language.insert("Accept").unwrap();
        assert_eq!(language.iter().collect::<Vec<_>>(), ["*"]);
    }

    #[test]
    fn vary_rejects_invalid_fields_even_after_wildcard() {
        for wildcard in [false, true] {
            let mut vary = Vary::new();
            if wildcard {
                vary.insert("*").unwrap();
            }
            for name in ["", "bad name", "Accept, X-Tenant", "x:y", "x\r\ny", "é"] {
                assert!(vary.insert(name).is_err(), "{name:?}");
            }
        }
    }
}
