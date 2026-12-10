//! Run fixture operations through the generated execution bridges.

use gqlift::{
    ResolverContext,
    input::{InputError, VariableValues},
    operation::{Error, Registered},
    schema::Executable,
    wiring::IntoResolverContext,
};

pub async fn run<D: Executable<A>, A>(
    api: &A,
    context: ResolverContext<&D::Request, &D::Loaders>,
    interpreted: bool,
    document: &str,
    name: &str,
    variables: &(impl VariableValues + ?Sized),
) -> Result<Vec<u8>, InputError> {
    let context = (&context).into_resolver_context();
    let mut output = Vec::new();
    let result = if interpreted {
        let schema = gqlift::interpreter::Interpreter::new(D::RUNTIME_SCHEMA.unwrap()).unwrap();
        let plan = schema.prepare(document, Some(name)).unwrap();
        D::execute_dynamic(api, context, &plan, variables, &mut output).await
    } else {
        let operation = D::Operation::ALL
            .iter()
            .copied()
            .find(|operation| operation.name() == name)
            .unwrap_or_else(|| panic!("unknown fixture operation: {name}"));
        D::execute_registered(operation, api, context, variables, &mut output).await
    };
    match result {
        Ok(_) => Ok(output),
        Err(Error::Input { source }) => Err(source),
        Err(error) => panic!("fixture execution failed: {error}"),
    }
}
