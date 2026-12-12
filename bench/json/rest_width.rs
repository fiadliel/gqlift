//! Measure binding and strict coercion independently of HTTP and JSON indexing.
use std::hint::black_box;

use criterion::Criterion;
use gqlift::{
    contract::{Documentation, EndpointInput, Operation, OperationType},
    input::{Input, InputError, Value},
    operation::Kind,
    wiring::input::{Expr, NoCache, Scalar, Type, Variable, decode_endpoint_variables_cached},
};
use gqlift_openapi::{Binding, Endpoint};
use gqlift_server::IndexedJson;

pub(super) struct Wide<const N: usize>;

const NAMES: [&str; 128] = [
    "arg000", "arg001", "arg002", "arg003", "arg004", "arg005", "arg006", "arg007", "arg008",
    "arg009", "arg010", "arg011", "arg012", "arg013", "arg014", "arg015", "arg016", "arg017",
    "arg018", "arg019", "arg020", "arg021", "arg022", "arg023", "arg024", "arg025", "arg026",
    "arg027", "arg028", "arg029", "arg030", "arg031", "arg032", "arg033", "arg034", "arg035",
    "arg036", "arg037", "arg038", "arg039", "arg040", "arg041", "arg042", "arg043", "arg044",
    "arg045", "arg046", "arg047", "arg048", "arg049", "arg050", "arg051", "arg052", "arg053",
    "arg054", "arg055", "arg056", "arg057", "arg058", "arg059", "arg060", "arg061", "arg062",
    "arg063", "arg064", "arg065", "arg066", "arg067", "arg068", "arg069", "arg070", "arg071",
    "arg072", "arg073", "arg074", "arg075", "arg076", "arg077", "arg078", "arg079", "arg080",
    "arg081", "arg082", "arg083", "arg084", "arg085", "arg086", "arg087", "arg088", "arg089",
    "arg090", "arg091", "arg092", "arg093", "arg094", "arg095", "arg096", "arg097", "arg098",
    "arg099", "arg100", "arg101", "arg102", "arg103", "arg104", "arg105", "arg106", "arg107",
    "arg108", "arg109", "arg110", "arg111", "arg112", "arg113", "arg114", "arg115", "arg116",
    "arg117", "arg118", "arg119", "arg120", "arg121", "arg122", "arg123", "arg124", "arg125",
    "arg126", "arg127",
];

impl<const N: usize> OperationType for Wide<N> {
    const CONTRACT: &'static Operation = &Operation {
        name: "Wide",
        description: None,
        kind: Kind::Query,
        request_policy: false,
        variables: &{
            let mut vars = [const {
                Variable {
                    name: "",
                    ty: Type::Scalar(Scalar::Int),
                    default: Expr::Missing,
                }
            }; N];
            let mut i = 0;
            while i < N {
                vars[i].name = NAMES[i];
                i += 1;
            }
            vars
        },
        documentation: Documentation::EMPTY,
        scalars: &[],
        fields: &[],
    };

    type Inputs<'a> = Vec<Input<Value<'a>>>;

    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<Self::Inputs<'_>, InputError> {
        decode_endpoint_variables_cached(Self::CONTRACT.variables, variables, &mut NoCache)
    }
}

fn width<const N: usize>(c: &mut Criterion) {
    let names = &NAMES[..N];
    let fields = names
        .iter()
        .map(|name| format!(r#""{name}":42"#))
        .collect::<Vec<_>>()
        .join(",");
    let body = IndexedJson::parse(format!("{{{fields}}}").into()).unwrap();
    let endpoint = Endpoint::<Wide<N>>::new("/wide", &[]).unwrap();
    c.bench_function(&format!("rest-width/body/{N}"), |b| {
        b.iter(|| {
            let bound = endpoint.bind(&[], &[], Some(black_box(&body))).unwrap();
            black_box(bound.decode().unwrap());
        });
    });

    let bindings = names
        .iter()
        .map(|&name| Binding::Query {
            variable: name,
            name,
        })
        .collect::<Vec<_>>();
    let query = names
        .iter()
        .rev()
        .map(|&name| (name, "42"))
        .collect::<Vec<_>>();
    let endpoint = Endpoint::<Wide<N>>::new("/wide", &bindings).unwrap();
    c.bench_function(&format!("rest-width/query/{N}"), |b| {
        b.iter(|| {
            let bound = endpoint.bind(&[], black_box(&query), None).unwrap();
            black_box(bound.decode().unwrap());
        });
    });
}

pub(super) fn measure(c: &mut Criterion) {
    width::<1>(c);
    width::<8>(c);
    width::<32>(c);
    width::<128>(c);
}
