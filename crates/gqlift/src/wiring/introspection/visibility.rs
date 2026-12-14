//! Prepare a caller's introspection graph before resolving any selections.

use std::collections::BTreeSet;

use super::{Object, Schema, Value};

/// Reusable storage. Ordinary operations never allocate a view.
#[derive(Default)]
pub struct Visibility(Option<Box<View>>);

/// Shared empty mask for compiled operations without introspection.
pub static ALL_VISIBLE: Visibility = Visibility(None);

#[derive(Default)]
struct View {
    states: Vec<State>,
    // Store each removed relationship once, in (implementor, interface) order.
    removed: BTreeSet<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Unseen,
    Hidden,
    Reached,
}

impl Visibility {
    /// Evaluate object visibility and retain the graph reachable from visible roots.
    ///
    /// # Errors
    /// Propagates policy failures and rejects introspection if the query root disappears.
    pub fn prepare<T: 'static>(
        &mut self,
        schema: &'static Schema,
        types: &'static [(usize, T)],
        mut visible: impl FnMut(&'static T) -> crate::Result<bool>,
    ) -> crate::Result<()> {
        let view = self.0.get_or_insert_with(Box::default);
        view.states.clear();
        view.states.resize(schema.records.len(), State::Unseen);
        view.removed.clear();
        let mut hidden = Vec::new();
        let query = schema.root().object("queryType");
        for (index, info) in types {
            if !visible(info)? {
                if query.is_some_and(|ty| ty.index == *index) {
                    return Err(crate::wiring::introspection_disabled_error());
                }
                view.states[*index] = State::Hidden;
                hidden.push(*index);
            }
        }
        if !hidden.is_empty() {
            view.prune(schema, hidden);
            if query.is_some_and(|ty| view.hidden(ty)) {
                return Err(crate::wiring::introspection_disabled_error());
            }
            view.repair_interfaces(schema);
        }
        view.visit(schema);
        Ok(())
    }

    /// Check whether this execution can expose an introspection record.
    #[must_use]
    pub fn allows(&self, object: &Object) -> bool {
        self.0
            .as_ref()
            .is_none_or(|view| view.states[object.index] == State::Reached)
    }

    pub(super) fn allows_link(&self, parent: Object, field: &str, child: Object) -> bool {
        self.allows(&child)
            && self
                .0
                .as_ref()
                .is_none_or(|view| view.link(parent.index, field, child.index))
    }
}

impl Object {
    fn children(self, field: &str) -> impl Iterator<Item = Self> {
        let indices = match self.value(field) {
            Some(Value::Objects(indices)) => *indices,
            _ => &[],
        };
        indices.iter().map(move |&index| Self { index, ..self })
    }

    fn output(self) -> Self {
        let mut ty = self.object("type").expect("generated field type");
        while let Some(inner) = ty.object("ofType") {
            ty = inner;
        }
        ty
    }
}

impl View {
    fn hidden(&self, ty: Object) -> bool {
        self.states[ty.index] == State::Hidden
    }

    // Named types occupy records 1..=type_names.len(). Track reverse references
    // so a long chain of empty types only needs one pass over its fields.
    fn prune(&mut self, schema: &'static Schema, mut hidden: Vec<usize>) {
        let mut dependents = vec![Vec::new(); schema.type_names.len() + 1];
        let mut remaining = vec![0usize; dependents.len()];
        for &(_, index) in schema.type_names {
            let ty = Object { schema, index };
            if self.hidden(ty) {
                continue;
            }
            for field in ty.children("fields") {
                dependents[field.output().index].push((index, Some(field.index)));
                remaining[index] += 1;
            }
            if matches!(ty.value("kind"), Some(Value::Text("UNION"))) {
                for member in ty.children("possibleTypes") {
                    dependents[member.index].push((index, None));
                    remaining[index] += 1;
                }
            }
        }
        while let Some(index) = hidden.pop() {
            for &(owner, field) in &dependents[index] {
                if let Some(field) = field {
                    self.states[field] = State::Hidden;
                }
                remaining[owner] -= 1;
                if remaining[owner] == 0 {
                    self.states[owner] = State::Hidden;
                    hidden.push(owner);
                }
            }
        }
    }

    fn link(&self, parent: usize, field: &str, child: usize) -> bool {
        match field {
            "interfaces" => !self.removed.contains(&(parent, child)),
            "possibleTypes" => !self.removed.contains(&(child, parent)),
            _ => true,
        }
    }

    // A narrower return type can disappear while the interface field remains.
    // Losing an implementation can in turn invalidate another field's subtype
    // or an inherited interface. Each round checks all fields against the same
    // subtype relation. This preserves transitivity: if A still satisfies B
    // and B still satisfies C, then A's fields also satisfy C.
    fn repair_interfaces(&mut self, schema: &'static Schema) {
        let mut invalid = Vec::new();
        loop {
            for &(_, index) in schema.type_names {
                let ty = Object { schema, index };
                if self.hidden(ty) {
                    continue;
                }
                for interface in ty.children("interfaces") {
                    if !self.hidden(interface)
                        && self.link(index, "interfaces", interface.index)
                        && !self.implements(ty, interface)
                    {
                        invalid.push((index, interface.index));
                    }
                }
            }
            if invalid.is_empty() {
                break;
            }
            self.removed.extend(invalid.drain(..));
        }
    }

    fn implements(&self, ty: Object, interface: Object) -> bool {
        interface.children("fields").all(|required| {
            if self.hidden(required) {
                return true;
            }
            let name = required.text("name");
            ty.children("fields").any(|field| {
                // A union loses a member only when the member itself is hidden.
                !self.hidden(field)
                    && field.text("name") == name
                    && !self
                        .removed
                        .contains(&(field.output().index, required.output().index))
            })
        })
    }

    fn visit(&mut self, schema: &'static Schema) {
        let mut pending = vec![0];
        for &(name, index) in schema.type_names {
            if name.starts_with("__") {
                pending.push(index);
            }
        }
        while let Some(index) = pending.pop() {
            if self.states[index] != State::Unseen {
                continue;
            }
            self.states[index] = State::Reached;
            for (name, value) in schema.records[index].fields {
                // Start with operation roots and directive definitions. The
                // schema's full type index would make every type reachable.
                match value {
                    Value::Object(child) => pending.push(*child),
                    Value::Objects(children) if *name != "types" => {
                        pending.extend(
                            children
                                .iter()
                                .copied()
                                .filter(|&child| self.link(index, name, child)),
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}
