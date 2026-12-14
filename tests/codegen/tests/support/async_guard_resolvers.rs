impl schema::objects::query::Resolvers for super::Api {
    async fn resolve_public(
        &self,
        _: schema::objects::query::context::Public<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(0)
    }
    fn resolve_first<'a>(
        &'a self,
        _: schema::objects::query::context::First<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed.lock().unwrap().push(1);
        ready(Ok(Some(1)))
    }
    fn resolve_second<'a>(
        &'a self,
        _: schema::objects::query::context::Second<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed.lock().unwrap().push(2);
        ready(Ok(Some(2)))
    }
    async fn resolve_rows(
        &self,
        _: schema::objects::query::context::Rows<'_, Self>,
    ) -> gqlift::Result<Vec<()>> {
        Ok(vec![(), ()])
    }
    async fn resolve_node(
        &self,
        _: schema::objects::query::context::Node<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Person(()))
    }
    async fn resolve_missing(
        &self,
        _: schema::objects::query::context::Missing<'_, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(None)
    }
}
impl schema::objects::person::Resolvers for super::Api {
    async fn resolve_id(
        &self,
        _: schema::objects::person::context::Id<'_, Self>,
    ) -> gqlift::Result<Option<i32>> {
        self.constructed.lock().unwrap().push(7);
        Ok(Some(42))
    }
}
impl schema::objects::row::Resolvers for super::Api {
    async fn resolve_value(
        &self,
        _: schema::objects::row::context::Value<'_, Self>,
    ) -> gqlift::Result<Option<i32>> {
        Ok(Some(3))
    }
}
impl schema::objects::mutation::Resolvers for super::Api {
    async fn resolve_edit(
        &self,
        _: schema::objects::mutation::context::Edit<'_, Self>,
    ) -> gqlift::Result<Option<i32>> {
        self.constructed.lock().unwrap().push(4);
        Ok(Some(4))
    }
}
impl schema::objects::subscription::Resolvers for super::Api {
    async fn subscribe_events<'a>(
        &'a self,
        _: schema::objects::subscription::context::Events<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<i32>>> {
        self.constructed.lock().unwrap().push(5);
        Ok(Box::pin(stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(Some(5))),
        ])))
    }
    async fn subscribe_open<'a>(
        &'a self,
        _: schema::objects::subscription::context::Open<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<i32>>> {
        Ok(Box::pin(stream::empty()))
    }
}

pub(super) fn run(
    api: &Api,
    request: &Request,
    budget: &ExecutionBudget,
    name: &str,
    dynamic: bool,
) -> Value {
    let operation = schema::registered::Operation::by_name(name).unwrap();
    let loaders = Loader::new(Permissions);
    let cx = ResolverContext::borrowed(request, &loaders);
    let variables = json!({"skip":true});
    let mut output = Vec::new();
    if dynamic {
        let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare(operation.document(), Some(name))
            .unwrap();
        block_on(schema::dynamic::run_into(
            api,
            cx.with_budget(budget),
            &plan,
            &variables,
            &mut output,
        ))
        .unwrap();
    } else {
        block_on(operation.run_into(api, cx.with_budget(budget), &variables, &mut output)).unwrap();
    }
    serde_json::from_slice(&output).unwrap()
}
