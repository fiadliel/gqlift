//! Field collection shared by build-time and interpreted plan construction.
//! Validated occurrences merge by response key for each applicable concrete type.

use std::collections::{BTreeSet, HashMap, HashSet};

use apollo_compiler::{
    ExecutableDocument, Node, Schema,
    executable::{Field, Selection, SelectionSet},
};

use crate::{Error, Location, unsupported};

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
    fn directives(&self, directives: &apollo_compiler::ast::DirectiveList) -> Result<Self, Error> {
        let mut guard = self.clone();
        for directive in &directives.0 {
            let expected = match directive.name.as_str() {
                "include" => true,
                "skip" => false,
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
/// An occurrence retained until request conditions determine inclusion and order.
pub struct Occurrence {
    /// Inherited and local directives for this occurrence.
    pub guard: Guard,
    /// Traversal position within its concrete selection group.
    pub position: usize,
    /// Query position of the field token.
    pub location: Option<Location>,
}
/// A merged response key with condition-aware occurrences and child sets.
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
struct Collector<'a> {
    schema: &'a Schema,
    document: &'a ExecutableDocument,
    concrete: &'a str,
    indices: HashMap<String, usize>,
    fragments: HashSet<(String, Guard)>,
    position: usize,
    fields: Vec<CollectedField>,
}
impl Collector<'_> {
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
                    let guard = inherited.directives(&field.directives)?;
                    if guard.never {
                        continue;
                    }
                    let key = field.alias.as_ref().unwrap_or(&field.name).to_string();
                    let location = field.location().and_then(|span| {
                        let source = self.document.sources.get(&span.file_id())?;
                        let prefix = source.source_text().get(..span.offset())?;
                        // Apollo currently returns byte columns. Count scalar values
                        // explicitly, independently of that upstream behavior.
                        let column = prefix.rsplit(['\r', '\n']).next()?.chars().count() + 1;
                        Some(Location {
                            line: span.line_column(&self.document.sources)?.line,
                            column,
                        })
                    });
                    let occurrence = Occurrence {
                        guard: guard.clone(),
                        position: self.position,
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
                    let guard = inherited.directives(&fragment.directives)?;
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
                    let guard = inherited.directives(&spread.directives)?;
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
    let mut collector = Collector {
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
