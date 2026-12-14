//! Derives and diagnostic helpers for gqlift resolvers.

mod resolver_error;

use proc_macro::{Delimiter, Group, Literal, Punct, Spacing, TokenStream, TokenTree};

/// Derive `From<YourError> for gqlift::ResolverError` so you can use `?` in resolvers.
///
/// Put `#[gqlift(code = "...")]` on a struct or on each enum variant. Clients
/// receive that code as both the message and `extensions.code`. To send a
/// separate message, use `#[gqlift(code = "missing", message = "Record not found.")]`.
///
/// Your error must implement `std::error::Error + Send + Sync + 'static`.
/// Gqlift retains it as the private source. The public message and code
/// are string literals and never include values from the error's fields.
///
/// If you renamed the dependency to `my_api`, put `#[gqlift(crate = "my_api")]`
/// on the struct or enum.
#[proc_macro_derive(ResolverError, attributes(gqlift))]
pub fn derive_resolver_error(input: TokenStream) -> TokenStream {
    resolver_error::expand(&syn::parse_macro_input!(input as syn::DeriveInput))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Emit a compile error at the first token, using the remaining tokens as
/// the message expression. Only invalid `fields!` entries invoke this macro.
#[allow(
    clippy::missing_panics_doc,
    reason = "The only parsed Rust is a fixed, valid macro path."
)]
#[proc_macro]
pub fn error_at(input: TokenStream) -> TokenStream {
    let mut tokens = input.into_iter();
    let Some(target) = tokens.next() else {
        return TokenStream::new();
    };
    // Braces work in both an impl item list and an expression. Give every
    // token of the invocation the caller's span, including the delimiters.
    let mut error: TokenStream = "::core::compile_error!".parse().expect("valid macro path");
    error.extend([TokenTree::Group(Group::new(
        Delimiter::Brace,
        tokens.collect(),
    ))]);
    error
        .into_iter()
        .map(|mut token| {
            token.set_span(target.span());
            token
        })
        .collect()
}

/// Borrow a model member, pointing projection errors at the member in `fields!`.
/// The first token identifies the member. The remaining tokens form the place
/// expression, including a context binding from the generated resolver.
#[proc_macro]
pub fn member_ref(input: TokenStream) -> TokenStream {
    let mut tokens = input.into_iter();
    let Some(member) = tokens.next() else {
        return TokenStream::new();
    };
    // Locate only the outer &(...) at the caller. The tokens inside the
    // parentheses must retain their original syntax contexts for hygiene.
    let mut borrow = Punct::new('&', Spacing::Alone);
    let mut place = Group::new(Delimiter::Parenthesis, tokens.collect());
    borrow.set_span(member.span());
    place.set_span(member.span());
    [TokenTree::Punct(borrow), TokenTree::Group(place)]
        .into_iter()
        .collect()
}

// Compare ASCII GraphQL-derived names at the first differing byte. A missing
// character or a swapped adjacent pair must leave identical suffixes.
fn nearby(typed: &str, member: &str) -> bool {
    let common = typed
        .bytes()
        .zip(member.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    match (&typed.as_bytes()[common..], &member.as_bytes()[common..]) {
        (tail, [_, rest @ ..]) if tail == rest => true,
        ([a, b, tail @ ..], [x, y, rest @ ..]) => a == y && b == x && tail == rest,
        _ => false,
    }
}

// Keep the generated member token intact so raw identifiers and spans survive
// dispatch. The returned flag distinguishes a GraphQL spelling from a typo.
fn suggestion<T: ToString>(typed: &str, mut names: impl Iterator<Item = T>) -> Option<(T, bool)> {
    let mut candidate = None;
    let mut ambiguous = false;
    while let (Some(graphql), Some(member)) = (names.next(), names.next()) {
        // An exact GraphQL spelling wins even if several Rust names are close.
        if graphql.to_string().trim_matches('"') == typed {
            return Some((member, true));
        }
        let rust = member.to_string();
        if nearby(typed, rust.strip_prefix("r#").unwrap_or(&rust)) {
            ambiguous |= candidate.is_some();
            candidate = Some((member, false));
        }
    }
    candidate.filter(|_| !ambiguous)
}

/// Diagnose an unmatched `fields!` entry. Input is the original identifier,
/// owner, helper invocation and dispatch prefix, then GraphQL/Rust name pairs.
/// Only generated ASCII GraphQL names are passed as string literals.
#[proc_macro]
pub fn unknown_field(input: TokenStream) -> TokenStream {
    let mut tokens = input.into_iter();
    let (Some(field), Some(owner), Some(TokenTree::Group(helper)), Some(TokenTree::Group(prefix))) =
        (tokens.next(), tokens.next(), tokens.next(), tokens.next())
    else {
        return TokenStream::new();
    };
    let owner = owner.to_string();
    let owner = owner.trim_matches('"');
    let spelling = field.to_string();
    let typed = spelling.strip_prefix("r#").unwrap_or(&spelling);
    let Some((member, graphql_spelling)) = suggestion(typed, tokens) else {
        let message = format!(
            "`fields!({spelling})`: `{owner}` has no field `{spelling}`. Use the snake-case GraphQL field name."
        );
        return error_at(
            [field, TokenTree::Literal(Literal::string(&message))]
                .into_iter()
                .collect(),
        );
    };
    let message = if graphql_spelling {
        format!("`fields!({typed})`: use Rust field names for `{owner}`. Did you mean `{member}`?")
    } else {
        format!("`fields!({typed})`: `{owner}` has no field `{typed}`. Did you mean `{member}`?")
    };
    // Re-enter the existing resolver stub to suppress a secondary missing-method
    // error. Keep the original field token for error_at! and the generated member
    // token for dispatch, including raw identifiers.
    let mut args = prefix.stream();
    let source = [field.clone(), field].into_iter().collect();
    let diagnostic = TokenStream::from(TokenTree::Literal(Literal::string(&message)));
    args.extend([
        member,
        TokenTree::Group(Group::new(Delimiter::Bracket, source)),
        TokenTree::Group(Group::new(Delimiter::Bracket, diagnostic)),
    ]);
    let mut call = helper.stream();
    call.extend([TokenTree::Group(Group::new(Delimiter::Brace, args))]);
    call
}

#[cfg(test)]
mod tests {
    use super::suggestion;

    #[test]
    fn ambiguous_field_typos_do_not_guess_a_resolver() {
        let names = ["value", "value", "valve", "valve"];
        assert_eq!(suggestion("vale", names.into_iter()), None);
        assert_eq!(
            suggestion("valv", names.into_iter()),
            Some(("valve", false))
        );
        assert_eq!(suggestion("valuex", names.into_iter()), None);
    }

    #[test]
    fn graphql_spelling_takes_precedence_over_nearby_names() {
        let names = ["typex", "typex", "types", "types", "type", "r#type"];
        assert_eq!(
            suggestion("type", names.into_iter()),
            Some(("r#type", true))
        );
    }
}
