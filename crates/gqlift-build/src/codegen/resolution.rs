//! Classify resolver sources before invocation emission.

use apollo_compiler::ast::FieldDefinition;

use super::{BTreeSet, introspection, output::Ownership};

pub(super) enum Resolution {
    Field(FieldResolver),
    SubscriptionEvent,
}

/// Schema fields share one classifier; supplied events belong to operation execution.
pub(super) enum FieldResolver {
    Application(Application),
    Introspection(introspection::Resolver),
    Typename,
}

pub(super) struct Application {
    pub instrumented: bool,
    pub lookahead: bool,
}

/// Only these sources need an opaque registered resolver helper.
#[derive(Clone, Copy)]
pub(super) enum Helper<'a> {
    Application(&'a Application),
    Introspection(&'a introspection::Resolver),
}

impl Resolution {
    pub(super) fn application(&self) -> Option<&Application> {
        match self {
            Self::Field(FieldResolver::Application(application)) => Some(application),
            Self::Field(FieldResolver::Introspection(_) | FieldResolver::Typename)
            | Self::SubscriptionEvent => None,
        }
    }

    pub(super) fn is_typename(&self) -> bool {
        matches!(self, Self::Field(FieldResolver::Typename))
    }

    pub(super) fn helper(&self) -> Option<Helper<'_>> {
        match self {
            Self::Field(resolver) => resolver.helper(),
            Self::SubscriptionEvent => None,
        }
    }

    pub(super) fn requires_application(&self) -> bool {
        match self {
            Self::Field(resolver) => matches!(resolver, FieldResolver::Application(_)),
            Self::SubscriptionEvent => true,
        }
    }

    pub(super) fn ownership(&self) -> Ownership {
        match self {
            Self::SubscriptionEvent => Ownership::Shared,
            Self::Field(_) => Ownership::Owned,
        }
    }
}

impl FieldResolver {
    pub(super) fn lower(
        owner: &str,
        name: &str,
        field: &FieldDefinition,
        instrumented: &BTreeSet<(&str, &str)>,
        lookahead: &BTreeSet<(&str, &str)>,
    ) -> Self {
        if name == "__typename" {
            Self::Typename
        } else if let Some(resolver) =
            introspection::Resolver::classify(owner, name, &field.ty, &field.arguments)
        {
            Self::Introspection(resolver)
        } else {
            let coordinate = (owner, name);
            Self::Application(Application {
                instrumented: instrumented.contains(&coordinate),
                lookahead: lookahead.contains(&coordinate),
            })
        }
    }

    pub(super) fn helper(&self) -> Option<Helper<'_>> {
        match self {
            Self::Application(application) => Some(Helper::Application(application)),
            Self::Introspection(resolver) => Some(Helper::Introspection(resolver)),
            Self::Typename => None,
        }
    }
}
