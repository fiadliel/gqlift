//! Deterministic models and separate Gqlift/Apollo resolver adapters.

use std::borrow::Cow;

use apollo_compiler::{
    resolvers::{ExecutionError, ObjectValue, ResolveInfo, ResolvedValue},
    response::JsonValue,
};

use super::schema;

pub(super) struct Api;

#[derive(Clone, Copy)]
pub(super) struct Record {
    id: &'static str,
    name: &'static str,
}

const PERSON: Record = Record {
    id: "1",
    name: "Ada",
};
const TEAM: Record = Record {
    id: "2",
    name: "Tools",
};

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Record;
    type Team = Record;
    type Group = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_node(
        &self,
        _: schema::objects::query::context::Node<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::Node<Self>>> {
        Ok(Some(schema::interfaces::Node::Person(PERSON)))
    }

    async fn resolve_nodes(
        &self,
        _: schema::objects::query::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Option<Vec<Option<schema::interfaces::Node<Self>>>>> {
        use schema::interfaces::Node;
        Ok(Some(vec![
            Some(Node::Person(PERSON)),
            None,
            Some(Node::Team(TEAM)),
        ]))
    }

    async fn resolve_search(
        &self,
        _: schema::objects::query::context::Search<'_, Self>,
    ) -> gqlift::Result<Option<Vec<Option<schema::unions::Search<Self>>>>> {
        use schema::unions::Search;
        Ok(Some(vec![
            Some(Search::Team(TEAM)),
            Some(Search::Person(PERSON)),
            None,
        ]))
    }

    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(match cx.args.value {
            gqlift::input::Input::Value(value) => Some(Cow::Borrowed(value)),
            gqlift::input::Input::Missing | gqlift::input::Input::Null => None,
        })
    }

    async fn resolve_numbers(
        &self,
        _: schema::objects::query::context::Numbers<'_, Self>,
    ) -> gqlift::Result<Vec<i32>> {
        Ok(vec![0, -1, 42])
    }

    async fn resolve_group(
        &self,
        _: schema::objects::query::context::Group<'_, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(Some(()))
    }

    async fn resolve_required_group(
        &self,
        _: schema::objects::query::context::RequiredGroup<'_, Self>,
    ) -> gqlift::Result<()> {
        Ok(())
    }
}

impl schema::objects::group::Resolvers for Api {
    async fn resolve_node(
        &self,
        _: schema::objects::group::context::Node<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Person(PERSON))
    }

    async fn resolve_nodes(
        &self,
        _: schema::objects::group::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Vec<schema::interfaces::Node<Self>>> {
        Ok(vec![
            schema::interfaces::Node::Person(PERSON),
            schema::interfaces::Node::Team(TEAM),
        ])
    }

    async fn resolve_maybe_nodes(
        &self,
        _: schema::objects::group::context::MaybeNodes<'_, Self>,
    ) -> gqlift::Result<Option<Vec<schema::interfaces::Node<Self>>>> {
        Ok(Some(vec![
            schema::interfaces::Node::Person(PERSON),
            schema::interfaces::Node::Team(TEAM),
        ]))
    }

    async fn resolve_search(
        &self,
        _: schema::objects::group::context::Search<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::unions::Search<Self>>>> {
        Ok(vec![
            Some(schema::unions::Search::Team(TEAM)),
            Some(schema::unions::Search::Person(PERSON)),
            None,
        ])
    }
}

fn fail(enabled: bool, message: &'static str) -> gqlift::Result<()> {
    if enabled {
        Err(gqlift::ResolverError::new(message, "fixture_failure"))
    } else {
        Ok(())
    }
}

impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id);

    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        fail(cx.args.fail, "name failed")?;
        Ok(format!("{}{}", cx.args.prefix.unwrap_or_default(), cx.parent.name).into())
    }

    async fn resolve_scores(
        &self,
        cx: schema::objects::person::context::Scores<'_, Self>,
    ) -> gqlift::Result<Option<Vec<Option<i32>>>> {
        fail(cx.args.fail, "scores failed")?;
        Ok(Some(vec![Some(7), None, Some(-2)]))
    }
}

impl schema::objects::team::Resolvers for Api {
    schema::objects::team::fields!(id);

    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::team::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        fail(cx.args.fail, "name failed")?;
        Ok(format!("{}{}", cx.args.prefix.unwrap_or_default(), cx.parent.name).into())
    }

    async fn resolve_size(
        &self,
        cx: schema::objects::team::context::Size<'_, Self>,
    ) -> gqlift::Result<i32> {
        fail(cx.args.fail, "size failed")?;
        Ok(3)
    }
}

/// A separate adapter for the same fixture data, without Gqlift's field collector,
/// argument binding, completion, or encoder.
pub(super) enum Reference {
    Query,
    Group,
    Person,
    Team,
}

impl ObjectValue for Reference {
    fn type_name(&self) -> &str {
        match self {
            Self::Query => "Query",
            Self::Group => "Group",
            Self::Person => "Person",
            Self::Team => "Team",
        }
    }

    fn resolve_field<'a>(
        &'a self,
        info: &'a ResolveInfo<'a>,
    ) -> Result<ResolvedValue<'a>, ExecutionError> {
        use ResolvedValue as R;
        if info.arguments().get("fail").and_then(JsonValue::as_bool) == Some(true) {
            return Err(ExecutionError {
                message: format!("{} failed", info.field_name()),
            });
        }
        let value = match (self, info.field_name()) {
            (Self::Query | Self::Group, "node") => R::object(Self::Person),
            (Self::Query, "group" | "requiredGroup") => R::object(Self::Group),
            (Self::Group, "nodes" | "maybeNodes") => {
                R::list([R::object(Self::Person), R::object(Self::Team)])
            }
            (Self::Query, "nodes") => {
                R::list([R::object(Self::Person), R::null(), R::object(Self::Team)])
            }
            (Self::Query | Self::Group, "search") => {
                R::list([R::object(Self::Team), R::object(Self::Person), R::null()])
            }
            (Self::Query, "echo") => {
                R::Leaf(info.arguments().get("value").cloned().unwrap_or_default())
            }
            (Self::Query, "numbers") => R::list([0, -1, 42].map(R::leaf)),
            (Self::Person, "scores") => R::list([R::leaf(7), R::null(), R::leaf(-2)]),
            (Self::Team, "size") => R::leaf(3),
            (Self::Person | Self::Team, field @ ("id" | "name")) => {
                let record = if matches!(self, Self::Person) {
                    PERSON
                } else {
                    TEAM
                };
                if field == "id" {
                    R::leaf(record.id)
                } else {
                    let prefix = info
                        .arguments()
                        .get("prefix")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    R::leaf(format!("{prefix}{}", record.name))
                }
            }
            _ => return Err(self.unknown_field_error(info)),
        };
        Ok(value)
    }
}
