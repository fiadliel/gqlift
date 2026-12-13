//! Render the validated plan without generating runtime transport contracts.

use std::{collections::BTreeMap, fmt::Write};

use apollo_compiler::{
    Schema,
    ast::{Type, Value},
};

use super::{
    Field, contracts, plan,
    types::{self, Nullability, OutputType},
};

pub(super) fn render(schema: &Schema, operations: &[plan::Operation<'_>]) -> String {
    let mut operations = operations.iter().collect::<Vec<_>>();
    operations.sort_by_key(|op| &op.definition.name);
    let mut text = String::new();
    for op in operations {
        let def = op.definition;
        let name = def.name.as_ref().expect("validated named operation");
        writeln!(text, "{} {name}", def.operation_type).unwrap();
        let mut shape = Shape {
            schema,
            lines: BTreeMap::new(),
        };
        for var in &def.variables {
            shape.lines.insert(
                format!("${}", var.name),
                format!(": {}{}", var.ty, default(var.default_value.as_deref())),
            );
            shape.input(&var.ty);
        }
        for &root in op.roots.indices() {
            shape.output(&op.fields, &op.fields[root], "data");
        }
        for (path, suffix) in shape.lines {
            writeln!(text, "  {path}{suffix}").unwrap();
        }
    }
    text
}

struct Shape<'a> {
    schema: &'a Schema,
    lines: BTreeMap<String, String>,
}

impl Shape<'_> {
    fn enumeration(&mut self, name: &str) {
        if let Some(def) = self.schema.types[name].as_enum() {
            let mut values = def
                .values
                .keys()
                .map(apollo_compiler::Name::as_str)
                .collect::<Vec<_>>();
            values.sort_unstable();
            self.lines
                .insert(format!("enum {name}"), format!(" = {}", values.join(" | ")));
        }
    }

    fn input(&mut self, ty: &Type) {
        let name = types::named(ty);
        let Some(def) = self.schema.types[name].as_input_object() else {
            self.enumeration(name);
            return;
        };
        let marker = if def.is_one_of() { " @oneOf" } else { "" };
        // Insert before following edges, since input objects can be recursive.
        if self
            .lines
            .insert(format!("input {name}"), marker.to_owned())
            .is_some()
        {
            return;
        }
        for field in def.fields.values() {
            self.lines.insert(
                format!("input {name}.{}", field.name),
                format!(": {}{}", field.ty, default(field.default_value.as_deref())),
            );
            self.input(&field.ty);
        }
    }

    fn output(&mut self, fields: &[Field], field: &Field, parent: &str) {
        let path = format!("{parent}.{}", field.key);
        let ty = field.output().ty();
        let mut line = format!(": {}", output_type(&ty));
        if contracts::conditional(field, fields) {
            line.push_str(" (conditional)");
        }
        if field.resolution.is_typename() {
            write!(line, " = {}", field.owner).unwrap();
        }
        self.lines.insert(path.clone(), line);
        self.enumeration(ty.named());
        for (name, id) in field.output().members() {
            let branch = if field.output().is_abstract() {
                let branch = format!("{path}<{name}>");
                // Even a member with no selected fields is a possible response.
                self.lines.insert(branch.clone(), String::new());
                branch
            } else {
                path.clone()
            };
            for &index in field.children() {
                if fields[index].owner_type == id {
                    self.output(fields, &fields[index], &branch);
                }
            }
        }
    }
}

fn output_type(ty: &OutputType) -> String {
    let mut text = match ty {
        OutputType::Named { name, .. } => name.to_string(),
        OutputType::List { inner, .. } => format!("[{}]", output_type(inner)),
    };
    match ty.nullability() {
        Nullability::Strict => text.push('!'),
        Nullability::Semantic => text.push_str(" @semanticNonNull"),
        Nullability::Nullable => {}
    }
    text
}

fn default(value: Option<&Value>) -> String {
    value.map_or_else(String::new, |v| format!(" = {}", literal(v)))
}

// Object key order is immaterial, but list order and omitted vs null matter.
fn literal(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let mut fields = fields
                .iter()
                .map(|(key, v)| format!("{key}: {}", literal(v)))
                .collect::<Vec<_>>();
            fields.sort_unstable();
            format!("{{{}}}", fields.join(", "))
        }
        Value::List(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|v| literal(v))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(s) => serde_json::to_string(s).unwrap(),
        _ => value.serialize().no_indent().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn snapshot(schema: &str, ops: &str) -> String {
        let mut text = String::new();
        let file = crate::generation::Options::builder()
            .introspection(false)
            .build()
            .generate(
                vec![(Path::new("schema"), schema.to_owned())],
                vec![(Path::new("operations"), ops.to_owned())],
                Some(&mut text),
            )
            .unwrap();
        assert!(!prettyplease::unparse(&file).contains("pub static CONTRACT"));
        text
    }

    #[test]
    fn operation_snapshot_selects_only_reachable_types_and_orders_defaults() {
        let schema = "
          enum Order { TITLE LEAD }
          input Choice @oneOf { name: String id: ID }
          input Filter { next: Filter order: Order! = TITLE by: Choice }
          type Query { projects(filter: Filter): [Project!]! }
          type Project { title: String! status: Order }
        ";
        let ops = "query Read($f: Filter = {next: null, order: LEAD}) { projects(filter: $f) { label: title status } }";
        let baseline = snapshot(schema, ops);
        assert_eq!(
            baseline,
            concat!(
                "query Read\n",
                "  $f: Filter = {next: null, order: LEAD}\n",
                "  data.projects: [Project!]!\n",
                "  data.projects.label: String!\n",
                "  data.projects.status: Order\n",
                "  enum Order = LEAD | TITLE\n",
                "  input Choice @oneOf\n",
                "  input Choice.id: ID\n",
                "  input Choice.name: String\n",
                "  input Filter\n",
                "  input Filter.by: Choice\n",
                "  input Filter.next: Filter\n",
                "  input Filter.order: Order! = TITLE\n",
            )
        );
        assert_eq!(
            baseline,
            snapshot(
                &schema
                    .replace("TITLE LEAD", "LEAD TITLE")
                    .replace("title: String!", "unused: Int \"doc\" title: String!"),
                "query Read($f: Filter = {order: LEAD, next: null}) { projects(filter: $f) { ...Card } } fragment Card on Project { status label: title }"
            )
        );
        assert_ne!(
            baseline,
            snapshot(&schema.replace("= TITLE", "= LEAD"), ops)
        );
        assert_ne!(
            baseline,
            snapshot(&schema.replace("[Project!]!", "[Project]!"), ops)
        );
    }

    #[test]
    fn operation_snapshot_preserves_variants_and_relative_conditions() {
        let schema = "directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION
          type Query { result: Result! }
          union Result = Person | Team
          type Person { name: String @semanticNonNull }
          type Team { id: ID! }";
        let text = snapshot(
            schema,
            "query Read($show: Boolean!) { result @include(if: $show) { kind: __typename ... on Person { name } } }",
        );
        assert_eq!(
            text,
            concat!(
                "query Read\n",
                "  $show: Boolean!\n",
                "  data.result: Result! (conditional)\n",
                "  data.result<Person>\n",
                "  data.result<Person>.kind: String! = Person\n",
                "  data.result<Person>.name: String @semanticNonNull\n",
                "  data.result<Team>\n",
                "  data.result<Team>.kind: String! = Team\n",
            )
        );
    }
}
