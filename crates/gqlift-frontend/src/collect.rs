//! Field collection shared by build-time and interpreted plan construction.
//! Validated occurrences merge by response key for each applicable concrete type.

use std::collections::{BTreeSet, HashMap, HashSet};

use apollo_compiler::{
    ExecutableDocument, Node, Schema,
    executable::{Field, Selection, SelectionSet},
};

use crate::{Error, Location, Locations, unsupported};

/// Variables used as non-null Boolean directive arguments in this operation.
/// Inspect syntax before folding guards, including reachable named fragments.
#[must_use]
pub fn condition_variables(document: &ExecutableDocument, set: &SelectionSet) -> BTreeSet<String> {
    let mut variables = BTreeSet::new();
    let mut fragments = HashSet::new();
    let mut pending = vec![set];
    while let Some(set) = pending.pop() {
        for selection in &set.selections {
            let directives = match selection {
                Selection::Field(field) => {
                    pending.extend(field.selection_set.iter());
                    &field.directives
                }
                Selection::InlineFragment(fragment) => {
                    pending.push(&fragment.selection_set);
                    &fragment.directives
                }
                Selection::FragmentSpread(spread) => {
                    if fragments.insert(&spread.fragment_name) {
                        pending.push(&document.fragments[&spread.fragment_name].selection_set);
                    }
                    &spread.directives
                }
            };
            for directive in &directives.0 {
                if matches!(directive.name.as_str(), "skip" | "include") {
                    for argument in &directive.arguments {
                        if argument.name == "if"
                            && let apollo_compiler::ast::Value::Variable(name) = &*argument.value
                        {
                            variables.insert(name.to_string());
                        }
                    }
                }
            }
        }
    }
    variables
}

/// One Boolean variable test in a selection's inherited condition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Test {
    /// GraphQL variable name.
    pub variable: String,
    /// Whether the variable must be true or false.
    pub expected: bool,
}
/// Conjunction of directive tests on a path through fields and fragments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Guard {
    /// Canonical variable tests, sorted by variable name.
    pub tests: Vec<Test>,
    /// A literal or contradictory condition excludes this path entirely.
    pub never: bool,
}
impl Guard {
    fn directives(
        &self,
        directives: &apollo_compiler::ast::DirectiveList,
        allow_custom: bool,
    ) -> Result<Self, Error> {
        let mut guard = self.clone();
        for directive in &directives.0 {
            let expected = match directive.name.as_str() {
                "include" => true,
                "skip" => false,
                _ if allow_custom => continue,
                name => return Err(unsupported(format!("selection_directive:{name}"))),
            };
            let value = &directive
                .arguments
                .iter()
                .find(|argument| argument.name == "if")
                .expect("validated directive argument")
                .value;
            match &**value {
                apollo_compiler::ast::Value::Boolean(value) => guard.never |= *value != expected,
                apollo_compiler::ast::Value::Variable(name) => {
                    match guard
                        .tests
                        .binary_search_by(|test| test.variable.as_str().cmp(name.as_str()))
                    {
                        Ok(index) => guard.never |= guard.tests[index].expected != expected,
                        Err(index) => guard.tests.insert(
                            index,
                            Test {
                                variable: name.to_string(),
                                expected,
                            },
                        ),
                    }
                }
                _ => unreachable!("validated Boolean directive value"),
            }
        }
        Ok(guard)
    }
}
/// A selection set contributed by one potentially included field occurrence.
#[derive(Clone)]
pub struct ConditionalSet {
    /// Original selection syntax.
    pub set: SelectionSet,
    /// Conditions inherited from this occurrence's parent path.
    pub guard: Guard,
}
impl ConditionalSet {
    /// Start collecting an operation without inherited conditions.
    #[must_use]
    pub fn root(set: &SelectionSet) -> Self {
        Self {
            set: set.clone(),
            guard: Guard::default(),
        }
    }
}
/// Identity of ordered, guarded child sets in one parsed executable document.
/// Pair this with the concrete output type(s) before reusing collected fields.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ChildKey(Vec<(apollo_compiler::parser::SourceSpan, Guard)>);

impl ChildKey {
    /// Each nonempty selection set in parsed syntax has a unique first token.
    /// Decline sharing for synthetic selections without a source span.
    #[must_use]
    pub fn from_sets(sets: &[ConditionalSet]) -> Option<Self> {
        sets.iter()
            .map(|set| {
                let span = match set.set.selections.first()? {
                    Selection::Field(field) => field.location(),
                    Selection::InlineFragment(fragment) => fragment.location(),
                    Selection::FragmentSpread(spread) => spread.location(),
                }?;
                Some((span, set.guard.clone()))
            })
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }
}

/// An occurrence retained until request conditions determine inclusion and order.
#[derive(Clone)]
pub struct Occurrence {
    /// Original syntax for distinguishing repeated fragment visits and reading field directives.
    pub field: Option<Node<Field>>,
    /// Inherited and local directives for this occurrence.
    pub guard: Guard,
    /// Traversal position within its concrete selection group.
    pub position: usize,
    /// Byte offset in the parsed source, including when position lookup is disabled.
    pub offset: Option<u32>,
    /// Query position of the field token.
    pub location: Option<Location>,
}
impl Occurrence {
    /// Custom field directives in source order, excluding built-in selection guards.
    pub fn directives(&self) -> impl Iterator<Item = &Node<apollo_compiler::ast::Directive>> {
        self.field
            .iter()
            .flat_map(|field| field.directives.iter())
            .filter(|d| !matches!(d.name.as_str(), "skip" | "include"))
    }
}
/// A merged response key with condition-aware occurrences and child sets.
#[derive(Clone)]
pub struct CollectedField {
    /// First syntactic occurrence; compatible occurrences share its arguments.
    pub field: Node<Field>,
    /// Children retain the condition of their contributing field occurrence.
    pub children: Vec<ConditionalSet>,
    /// All potential field positions, before evaluating request conditions.
    pub locations: Vec<Location>,
    /// Conditions and traversal positions used to choose runtime field order.
    pub occurrences: Vec<Occurrence>,
}
fn implements(schema: &Schema, name: &str, target: &str) -> bool {
    let interfaces = match &schema.types[name] {
        apollo_compiler::schema::ExtendedType::Object(object) => &object.implements_interfaces,
        apollo_compiler::schema::ExtendedType::Interface(interface) => {
            &interface.implements_interfaces
        }
        _ => return false,
    };
    interfaces.iter().any(|interface| {
        interface.as_str() == target || implements(schema, interface.as_str(), target)
    })
}
/// Concrete types accepted by a composite output. Empty for scalar leaves.
#[must_use]
pub fn concrete_types(schema: &Schema, name: &str) -> Vec<String> {
    let ty = &schema.types[name];
    if ty.as_object().is_some() {
        return vec![name.to_owned()];
    }
    let mut names = if let Some(union) = ty.as_union() {
        union
            .members
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    } else if ty.as_interface().is_some() {
        schema
            .types
            .iter()
            .filter(|(_, ty)| ty.as_object().is_some())
            .filter(|(object, _)| implements(schema, object.as_str(), name))
            .map(|(name, _)| name.to_string())
            .collect()
    } else {
        Vec::new()
    };
    names.sort();
    names
}
struct Collector<'a, 'sources> {
    field_directives: bool,
    locations: Option<&'a mut Locations<'sources>>,
    schema: &'a Schema,
    document: &'a ExecutableDocument,
    concrete: &'a str,
    indices: HashMap<String, usize>,
    fragments: HashSet<(String, Guard)>,
    position: usize,
    fields: Vec<CollectedField>,
}
impl Collector<'_, '_> {
    fn applies(&self, condition: &str) -> bool {
        if condition == self.concrete {
            return true;
        }
        let Some(ty) = self.schema.types.get(condition) else {
            return false;
        };
        if let Some(union) = ty.as_union() {
            union.members.iter().any(|member| member == self.concrete)
        } else if ty.as_interface().is_some() {
            implements(self.schema, self.concrete, condition)
        } else {
            false
        }
    }
    fn visit(&mut self, set: &SelectionSet, inherited: &Guard) -> Result<(), Error> {
        for selection in &set.selections {
            match selection {
                Selection::Field(field) => {
                    let guard = inherited.directives(&field.directives, self.field_directives)?;
                    if guard.never {
                        continue;
                    }
                    let key = field.alias.as_ref().unwrap_or(&field.name).to_string();
                    let span = field.location();
                    let location = self
                        .locations
                        .as_deref_mut()
                        .and_then(|index| index.get(span?));
                    let occurrence = Occurrence {
                        field: self.field_directives.then(|| field.clone()),
                        guard: guard.clone(),
                        position: self.position,
                        offset: span.and_then(|span| span.offset().try_into().ok()),
                        location,
                    };
                    self.position += 1;
                    let children = field.selection_set.iter().map(|set| ConditionalSet {
                        set: set.clone(),
                        guard: guard.clone(),
                    });
                    if let Some(&index) = self.indices.get(&key) {
                        let merged = &mut self.fields[index];
                        merged.locations.extend(location);
                        merged.occurrences.push(occurrence);
                        merged.children.extend(children);
                    } else {
                        self.indices.insert(key, self.fields.len());
                        self.fields.push(CollectedField {
                            field: field.clone(),
                            children: children.collect(),
                            locations: location.into_iter().collect(),
                            occurrences: vec![occurrence],
                        });
                    }
                }
                Selection::InlineFragment(fragment) => {
                    let guard = inherited.directives(&fragment.directives, false)?;
                    if guard.never {
                        continue;
                    }
                    if fragment
                        .type_condition
                        .as_ref()
                        .is_none_or(|condition| self.applies(condition.as_str()))
                    {
                        self.visit(&fragment.selection_set, &guard)?;
                    }
                }
                Selection::FragmentSpread(spread) => {
                    let guard = inherited.directives(&spread.directives, false)?;
                    if guard.never {
                        continue;
                    }
                    let fragment = &self.document.fragments[&spread.fragment_name];
                    if !fragment.directives.is_empty() {
                        return Err(unsupported("fragment_directives"));
                    }
                    if self.applies(fragment.type_condition().as_str())
                        && self
                            .fragments
                            .insert((spread.fragment_name.to_string(), guard.clone()))
                    {
                        self.visit(&fragment.selection_set, &guard)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Collect fields for one concrete branch, expanding named/inline fragments.
///
/// # Errors
/// Selection directives other than `@skip` and `@include` remain unsupported.
/// The document must already have passed GraphQL validation.
pub fn fields(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[ConditionalSet],
    concrete: &str,
) -> Result<Vec<CollectedField>, Error> {
    fields_with_locations(
        schema,
        document,
        sets,
        concrete,
        Some(&mut Locations::new(&document.sources)),
    )
}

/// Collect byte offsets without resolving line and column numbers. Registered
/// operations only need ordering and conditions. The interpreter retains the
/// offsets for deferred error reporting.
///
/// # Errors
/// Returns the same collection errors as [`fields`].
pub fn fields_without_locations(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[ConditionalSet],
    concrete: &str,
) -> Result<Vec<CollectedField>, Error> {
    fields_with_locations(schema, document, sets, concrete, None)
}

/// Collect fields using an optional position index shared across concrete
/// types and recursive visits within this document.
///
/// # Errors
/// Returns the same collection errors as [`fields`].
pub fn fields_with_locations(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[ConditionalSet],
    concrete: &str,
    locations: Option<&mut Locations<'_>>,
) -> Result<Vec<CollectedField>, Error> {
    fields_for_execution(schema, document, sets, concrete, locations, false)
}

/// Collect fields, optionally retaining custom field directives for typed binding.
/// Fragment directives other than skip and include are still rejected.
///
/// # Errors
/// Returns unsupported directive errors for locations outside the enabled set.
pub fn fields_for_execution(
    schema: &Schema,
    document: &ExecutableDocument,
    sets: &[ConditionalSet],
    concrete: &str,
    locations: Option<&mut Locations<'_>>,
    field_directives: bool,
) -> Result<Vec<CollectedField>, Error> {
    let mut collector = Collector {
        field_directives,
        locations,
        schema,
        document,
        concrete,
        indices: HashMap::new(),
        fragments: HashSet::new(),
        fields: Vec::new(),
        position: 0,
    };
    for set in sets {
        collector.visit(&set.set, &set.guard)?;
    }
    Ok(collector.fields)
}
