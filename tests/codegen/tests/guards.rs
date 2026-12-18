//! Synchronous guards authorize before resolver construction across execution paths.
#![allow(clippy::unused_async_trait_impl)]

use std::{
    borrow::Cow,
    pin::pin,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{StreamExt, executor::block_on, stream};
use gqlift::{
    ResolverContext, ResolverError,
    execution::{ExecutionBudget, ExecutionLimits},
    interpreter::Interpreter,
    operation::Registered,
};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("guards.rs");
}

#[derive(Default)]
struct Request {
    admin: bool,
    deny: Option<&'static str>,
    introspection: bool,
}
#[derive(Default)]
struct Api {
    guards: Mutex<Vec<&'static schema::FieldInfo>>,
    constructors: Mutex<Vec<&'static str>>,
    labels: AtomicUsize,
}
impl Api {
    fn constructed(&self, coordinate: &'static str) {
        self.constructors.lock().unwrap().push(coordinate);
    }
    fn checked(&self) -> Vec<&'static str> {
        self.guards
            .lock()
            .unwrap()
            .iter()
            .map(|field| field.coordinate)
            .collect()
    }
}
impl schema::Schema for Api {
    type Request = Request;
    type Loaders = ();

    fn allow_introspection(&self, request: &Request) -> bool {
        request.introspection
    }
    fn authorize_field(
        &self,
        request: &Request,
        field: &'static schema::FieldInfo,
        response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        response.constrain_cache(gqlift::CachePolicy::public(std::time::Duration::from_secs(
            60,
        )));
        response.vary("X-Tenant")?;
        self.guards.lock().unwrap().push(field);
        assert_eq!(field.coordinate, format!("{}.{}", field.owner, field.name));
        let annotations = field.directives()?;
        if field.coordinate == "Query.secret" {
            assert_eq!(annotations.auth.unwrap().role, schema::enums::Role::Admin);
            assert_eq!(annotations.scope.iter().next().unwrap().name, "read");
        }
        if field.owner == "Person" {
            assert!(field.owner_directives()?.auth.is_some());
        }
        if request.deny == Some(field.coordinate) || (!request.admin && annotations.auth.is_some())
        {
            return Err(ResolverError::new("Access denied", "forbidden"));
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Person = ();
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_public<'a>(
        &'a self,
        cx: schema::objects::query::context::Public<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.response.constrain_cache(gqlift::CachePolicy::private(
            std::time::Duration::from_secs(10),
        ));
        cx.response.vary("Accept-Language")?;
        Ok("public".into())
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::query::context::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Query.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_lookup<'a>(
        &'a self,
        cx: schema::objects::query::context::Lookup<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed("Query.lookup");
        std::future::ready(Ok(Some(cx.args.value)))
    }
    async fn resolve_person<'a>(
        &'a self,
        _: schema::objects::query::context::Person<'a, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(Some(()))
    }
    async fn resolve_missing<'a>(
        &'a self,
        _: schema::objects::query::context::Missing<'a, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(None)
    }
    async fn resolve_people<'a>(
        &'a self,
        _: schema::objects::query::context::People<'a, Self>,
    ) -> gqlift::Result<Vec<()>> {
        Ok(vec![(), ()])
    }
    async fn resolve_named<'a>(
        &'a self,
        _: schema::objects::query::context::Named<'a, Self>,
    ) -> gqlift::Result<schema::interfaces::Named<Self>> {
        Ok(schema::interfaces::Named::Person(()))
    }
}
impl schema::objects::person::Resolvers for Api {
    fn resolve_labels<'a>(
        &'a self,
        _: schema::objects::person::context::Labels<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Vec<Cow<'a, str>>>> + Send + 'a {
        let mut pending = self.labels.fetch_add(1, Ordering::Relaxed) % 2 == 1;
        async move {
            futures::future::poll_fn(|cx| {
                if std::mem::take(&mut pending) {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                } else {
                    std::task::Poll::Ready(())
                }
            })
            .await;
            Ok(vec![Cow::Borrowed("tag")])
        }
    }

    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("name".into())
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::person::context::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Person.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_required<'a>(
        &'a self,
        _: schema::objects::person::context::Required<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        self.constructed("Person.required");
        std::future::ready(Ok("required".into()))
    }
}
impl schema::objects::mutation::Resolvers for Api {
    fn resolve_first<'a>(
        &'a self,
        _: schema::objects::mutation::context::First<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.first");
        std::future::ready(Ok(Some("first".into())))
    }
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::mutation::context::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.secret");
        std::future::ready(Ok(Some("secret".into())))
    }
    fn resolve_required<'a>(
        &'a self,
        _: schema::objects::mutation::context::Required<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        self.constructed("Mutation.required");
        std::future::ready(Ok("required".into()))
    }
    fn resolve_after<'a>(
        &'a self,
        _: schema::objects::mutation::context::After<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<Cow<'a, str>>>> + Send + 'a {
        self.constructed("Mutation.after");
        std::future::ready(Ok(Some("after".into())))
    }
}
impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_other_events<'a>(
        &'a self,
        cx: schema::objects::subscription::context::OtherEvents<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<()>>> {
        assert_eq!(cx.args.value, 7);
        self.constructed("Subscription.otherEvents");
        Ok(Box::pin(stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(Some(()))),
        ])))
    }

    fn subscribe_events<'a>(
        &'a self,
        _: schema::objects::subscription::context::Events<'a, Self>,
        (): &Self::Loaders,
    ) -> impl Future<Output = gqlift::Result<gqlift::subscription::Source<'a, Option<()>>>> + Send
    {
        self.constructed("Subscription.events");
        std::future::ready(Ok(
            Box::pin(stream::iter([gqlift::subscription::SourceEvent::Event(
                Ok(Some(())),
            )])) as gqlift::subscription::Source<'a, Option<()>>,
        ))
    }
}

fn execute(
    api: &Api,
    request: &Request,
    name: &str,
    dynamic: bool,
    budgeted: bool,
    variables: &Value,
) -> Value {
    use gqlift::{interpreter::Interpreter, operation::Registered, schema::Executable};
    let operation = schema::registered::Operation::by_name(name).unwrap();
    let context = ResolverContext::borrowed(request, &());
    let mut output = Vec::new();
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    if dynamic {
        let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare(operation.document(), Some(name))
            .unwrap();
        if budgeted {
            block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                api,
                context.with_budget(&budget),
                &plan,
                variables,
                &mut output,
            ))
            .unwrap();
        } else {
            block_on(<schema::Definition as Executable<Api>>::run_dynamic_into(
                api,
                context,
                &plan,
                variables,
                &mut output,
            ))
            .unwrap();
        }
    } else if budgeted {
        block_on(operation.run_into(api, context.with_budget(&budget), variables, &mut output))
            .unwrap();
    } else {
        block_on(operation.run_into(api, context, variables, &mut output)).unwrap();
    }
    serde_json::from_slice(&output).unwrap()
}

#[path = "guards/authorization.rs"]
mod authorization;
#[path = "guards/budgets.rs"]
mod budgets;
#[path = "guards/execution.rs"]
mod execution;
#[path = "guards/introspection.rs"]
mod introspection;
#[path = "guards/response_policy.rs"]
mod response_policy;
#[path = "guards/subscriptions.rs"]
mod subscriptions;
