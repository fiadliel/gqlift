//! Validate the schema described by a filtered introspection response.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{Schema, schema::ExtendedType};
use serde_json::Value;

fn names(list: &Value) -> BTreeSet<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect()
}

/// Apply the returned type, field and relationship lists to the original SDL.
/// Signatures and input definitions are unchanged by visibility filtering.
pub fn validate(sdl: &str, description: &Value) {
    let mut schema = Schema::parse(sdl, "original.graphql").unwrap();
    let roots = schema.schema_definition.make_mut();
    assert_eq!(
        description["queryType"]["name"],
        roots.query.as_ref().unwrap().as_str()
    );
    if description["mutationType"].is_null() {
        roots.mutation = None;
    }
    if description["subscriptionType"].is_null() {
        roots.subscription = None;
    }
    let types: BTreeMap<_, _> = description["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ty| (ty["name"].as_str().unwrap(), ty))
        .collect();
    schema.types.retain(|name, definition| {
        let Some(ty) = types.get(name.as_str()) else {
            return false;
        };
        let (fields, interfaces) = match definition {
            ExtendedType::Object(object) => {
                let object = object.make_mut();
                (&mut object.fields, &mut object.implements_interfaces)
            }
            ExtendedType::Interface(interface) => {
                let interface = interface.make_mut();
                (&mut interface.fields, &mut interface.implements_interfaces)
            }
            ExtendedType::Union(union) => {
                let members = names(&ty["possibleTypes"]);
                union
                    .make_mut()
                    .members
                    .retain(|member| members.contains(member.as_str()));
                return true;
            }
            _ => return true,
        };
        let visible = names(&ty["fields"]);
        fields.retain(|field, _| visible.contains(field.as_str()));
        let implemented = names(&ty["interfaces"]);
        interfaces.retain(|interface| implemented.contains(interface.as_str()));
        true
    });
    let schema = schema.validate().unwrap();
    let implementers = schema.implementers_map();
    for (name, ty) in types {
        if schema.get_interface(name).is_some() {
            let objects = implementers
                .get(name)
                .into_iter()
                .flat_map(|set| &set.objects)
                .map(apollo_compiler::Name::as_str)
                .collect::<BTreeSet<_>>();
            assert_eq!(names(&ty["possibleTypes"]), objects, "{name}");
        }
    }
}
