//! Partial APIs intentionally omit the resolver traits their operations do not use.

#![allow(dead_code, clippy::unused_async_trait_impl)]

use std::{borrow::Cow, sync::Mutex};

pub(crate) mod schema {
    gqlift::include_schema!("resolver-contracts.rs");
}

pub(crate) struct ReadApi;
pub(crate) struct RootOnlyApi;
pub(crate) struct BareApi;
pub(crate) struct WriteApi(pub(crate) Mutex<String>);
pub(crate) struct ListenApi;

macro_rules! models {
    ($($api:ty),*) => {$(
        impl schema::Schema for $api {
            type Request = ();
            type Loaders = ();
        }

        impl schema::Models for $api {
            type Person = String;
            type Other = ();
            type PeoplePage = ();
        }
    )*};
}
models!(ReadApi, RootOnlyApi, BareApi, WriteApi, ListenApi);

macro_rules! person {
    ($($api:ty),*) => {$(
        impl schema::objects::person::Resolvers for $api {
            async fn resolve_name<'a>(&'a self, cx: schema::objects::person::context::Name<'a, Self>) -> gqlift::Result<Cow<'a, str>> {
                Ok(Cow::Borrowed(cx.parent))
            }
            async fn resolve_next<'a>(&'a self, cx: schema::objects::person::context::Next<'a, Self>) -> gqlift::Result<String> {
                Ok(cx.parent.clone())
            }
        }
    )*};
}
person!(ReadApi, WriteApi, ListenApi);

macro_rules! query {
    ($($api:ty),*) => {$(
        impl schema::objects::root_query::Resolvers for $api {
            async fn resolve_person<'a>(&'a self, _: schema::objects::root_query::context::Person<'a, Self>) -> gqlift::Result<String> {
                Ok("reader".into())
            }
            async fn resolve_page<'a>(&'a self, _: schema::objects::root_query::context::Page<'a, Self>) -> gqlift::Result<()> {
                Ok(())
            }
            async fn resolve_node<'a>(&'a self, _: schema::objects::root_query::context::Node<'a, Self>) -> gqlift::Result<schema::interfaces::Node<Self>> {
                Ok(schema::interfaces::Node::Person("node".into()))
            }
        }
    )*};
}
query!(ReadApi, RootOnlyApi);

impl schema::objects::root_mutation::Resolvers for WriteApi {
    async fn resolve_rename<'a>(
        &'a self,
        cx: schema::objects::root_mutation::context::Rename<'a, Self>,
    ) -> gqlift::Result<String> {
        let name = cx.args.name.to_owned();
        *self.0.lock().unwrap() = name.clone();
        Ok(name)
    }
}

impl schema::objects::root_subscription::Resolvers for ListenApi {
    async fn subscribe_changed<'a>(
        &'a self,
        _: schema::objects::root_subscription::context::Changed<'a, Self>,
        (): &(),
    ) -> gqlift::Result<gqlift::subscription::Source<'a, String>> {
        Err(gqlift::ResolverError::new(
            "The example source is unavailable.",
            "no_source",
        ))
    }
}
