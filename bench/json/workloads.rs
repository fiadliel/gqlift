//! Parse a variables object and bind its requested value, excluding HTTP framing.
#[path = "providers.rs"]
mod providers;
use gqlift::{
    input::{Input, VariableValues},
    wiring::input::{self, Expr, Scalar, Type, Variable},
};
use providers::{Hybrid, Serde, Sonic, Tokens};

#[derive(Clone, Copy, Debug)]
pub enum Backend {
    Current,
    Dom,
    RawTokens,
    SonicTokens,
    Hybrid,
}
pub const BACKENDS: [Backend; 5] = [
    Backend::Current,
    Backend::Dom,
    Backend::RawTokens,
    Backend::SonicTokens,
    Backend::Hybrid,
];

pub struct Case {
    pub name: &'static str,
    pub text: String,
    ty: Type,
}

impl Case {
    // Compare the bound result outside the timed section. Object key order can
    // differ between the sorted DOM and the insertion-ordered input providers.
    pub fn equivalent(&self, backend: Backend) -> bool {
        let result = |implementation| {
            self.bind(implementation, |value| {
                if let (Type::Custom(_), Input::Value(v)) = (self.ty, &value) {
                    let json =
                        input::parse_custom_cached::<serde_json::Value>(v.clone(), &input::NoCache)
                            .unwrap();
                    return json;
                }
                serde_json::Value::String(format!("{value:?}"))
            })
        };
        let matches = result(backend) == result(Backend::Current);
        if self.name == "marker" && matches!(backend, Backend::Dom) && !matches {
            return false;
        }
        assert!(matches, "{} {backend:?}", self.name);
        true
    }

    pub fn bind<T>(
        &self,
        backend: Backend,
        consume: impl FnOnce(Input<input::Value<'_>>) -> T,
    ) -> T {
        let definitions = [Variable {
            name: "x",
            ty: self.ty,
            default: Expr::Missing,
        }];
        let bind = |provider: &dyn VariableValues| {
            let value = input::decode_variables(&definitions, provider)
                .unwrap()
                .pop()
                .unwrap();
            consume(value)
        };
        match backend {
            Backend::Current => {
                bind(&serde_json::from_str::<gqlift_server::JsonVariables>(&self.text).unwrap())
            }
            Backend::Dom => bind(&serde_json::from_str::<serde_json::Value>(&self.text).unwrap()),
            Backend::RawTokens => bind(&Tokens::<Serde>::parse(&self.text).unwrap()),
            Backend::Hybrid => bind(&Hybrid::parse(&self.text).unwrap()),
            Backend::SonicTokens => bind(&Tokens::<Sonic>::parse(&self.text).unwrap()),
        }
    }
}

pub fn cases() -> Vec<Case> {
    let ids = Type::List(&Type::Scalar(Scalar::Id));
    let floats = Type::List(&Type::Scalar(Scalar::Float));
    let json = Type::Custom(&input::CustomScalar {
        name: "JSON",
        validate: input::validate::<serde_json::Value>,
    });
    let array = |items: Vec<String>| format!(r#"{{"x":[{}]}}"#, items.join(","));
    let numbers = (0..100)
        .map(|i| (u64::MAX - i).to_string())
        .collect::<Vec<_>>();
    let mut cases = vec![
        Case {
            name: "mixed",
            text: r#"{"x":{"n":123,"name":"Ada","alt":-22.50,"list":[false,null,"text",1e-2]}}"#
                .into(),
            ty: json,
        },
        Case {
            name: "string_ids",
            text: array(numbers.iter().map(|n| format!(r#""{n}""#)).collect()),
            ty: ids,
        },
        Case {
            name: "numeric_ids",
            text: array(numbers),
            ty: ids,
        },
        Case {
            name: "decimals",
            text: array((0..100).map(|i| format!("{i}.123456789e-4")).collect()),
            ty: floats,
        },
        Case {
            name: "nested",
            text: array(
                (0..16)
                    .map(|i| {
                        format!(
                            r#"{{"row":{{"values":[{i},1.25,18446744073709551615],"name":"Ada"}}}}"#
                        )
                    })
                    .collect(),
            ),
            ty: json,
        },
        Case {
            name: "escaped",
            text: array(
                (0..16)
                    .map(|i| format!(r#"{{"a\u0062":"hi\nthere","n":{i}}}"#))
                    .collect(),
            ),
            ty: json,
        },
        Case {
            name: "marker",
            text: r#"{"x":{"$serde_json::private::Number":"42"}}"#.into(),
            ty: json,
        },
    ];
    // Same decoded objects in the first four cases. Change only which
    // strings need unescaping, keeping numeric allocations out of the mix.
    for (name, key, value) in [
        ("escape_plain", "ab", "hi there"),
        ("escape_keys", r"a\u0062", "hi there"),
        ("escape_values", "ab", r"hi\u0020there"),
        ("escape_both", r"a\u0062", r"hi\u0020there"),
        ("escape_short", "ab", r"hi\nthere"),
        ("escape_pairs", "ab", r"\uD83E\uDD80\uD83D\uDE80"),
    ] {
        cases.push(Case {
            name,
            text: array(vec![format!(r#"{{"{key}":"{value}"}}"#); 16]),
            ty: json,
        });
    }
    cases
}
