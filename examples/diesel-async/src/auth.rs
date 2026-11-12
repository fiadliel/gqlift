//! Verified token claims and local signing fixtures, confined to this example.

use huskarl_axum::resource_server::{
    core::{
        EndpointUrl,
        crypto::{
            signer::{AsymmetricJwsSigner, AsymmetricJwsSignerSelector},
            verifier::JwsVerifierFactory,
        },
        jwk::JwksSource,
        jwt::Jwt,
    },
    validator::rfc9068::{Rfc9068AccessTokenClaims, Rfc9068Validator},
};
use huskarl_crypto_native::{
    NativeVerifierPlatform,
    asymmetric::signer::{GenerateAlgorithm, PrivateKey},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

pub(crate) type AuthError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type Validator = Rfc9068Validator<TenantClaims>;
pub(crate) type Claims = Rfc9068AccessTokenClaims<TenantClaims>;
pub(crate) const DEMO_ISSUER: &str = "https://issuer.example";
pub(crate) const DEMO_AUDIENCE: &str = "gqlift-diesel";

#[derive(Clone, Deserialize)]
pub(crate) struct TenantClaims {
    #[serde(deserialize_with = "positive_tenant")]
    pub tenant_id: i32,
}
fn positive_tenant<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let tenant = i32::deserialize(deserializer)?;
    if tenant <= 0 {
        return Err(serde::de::Error::custom("tenant_id must be positive"));
    }
    Ok(tenant)
}

pub(crate) async fn validator(
    issuer: &str,
    audience: &str,
    jwks_uri: Option<EndpointUrl>,
    factory: impl JwsVerifierFactory + 'static,
) -> Result<Validator, AuthError> {
    Ok(Rfc9068Validator::builder()
        .with_claims::<TenantClaims>()
        .issuer(issuer)
        .audience(audience)
        .maybe_jwks_uri(jwks_uri)
        .jws_verifier_factory(factory)
        .jws_verifier_platform(Arc::new(NativeVerifierPlatform))
        .build()
        .await?)
}
pub(crate) async fn from_env() -> Result<Validator, AuthError> {
    let issuer = std::env::var("GQLIFT_AUTH_ISSUER")?;
    let audience = std::env::var("GQLIFT_AUTH_AUDIENCE")?;
    let jwks_uri = std::env::var("GQLIFT_AUTH_JWKS_URL")?.parse()?;
    let client = huskarl_reqwest::ReqwestClient::builder()
        .mtls(huskarl_reqwest::mtls::NoMtls)
        .build()
        .await?;
    validator(
        &issuer,
        &audience,
        Some(jwks_uri),
        JwksSource::builder().http_client(client).build(),
    )
    .await
}

async fn issue(
    signer: &dyn AsymmetricJwsSigner,
    issuer: &str,
    audience: &str,
    claims: Value,
    expires: SystemTime,
) -> Result<String, AuthError> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let token = Jwt::builder()
        .typ("at+jwt")
        .iss(issuer)
        .audience(audience)
        .sub("example-user")
        .iat(expires - Duration::from_secs(3600))
        .exp(expires)
        .jti(Some(format!(
            "example-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
        .claims(claims)
        .build()
        .to_jws_compact(signer)
        .await?;
    Ok(token.expose_secret().to_owned())
}
fn token_claims(tenant: &Value, scope: &str) -> Value {
    json!({"client_id":"gqlift-example-client","tenant_id":tenant,"scope":scope})
}

// This command issues development credentials, not an OAuth authorization server.
// Only public/ is served over HTTP; bearer token files remain outside its docroot.
pub(crate) async fn write_fixtures() -> Result<(), AuthError> {
    let key = PrivateKey::generate(GenerateAlgorithm::Es256, Some("example-key".into()))?;
    let signer = key.select_asymmetric_signer().await;
    let root = Path::new("target/diesel-auth");
    std::fs::create_dir_all(root.join("public"))?;
    std::fs::create_dir_all(root.join("tokens"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.join("tokens"), std::fs::Permissions::from_mode(0o700))?;
    }
    let jwks = json!({"keys":[signer.public_key_jwk().as_ref()]});
    std::fs::write(
        root.join("public/jwks.json"),
        serde_json::to_vec_pretty(&jwks)?,
    )?;
    let expires = SystemTime::now() + Duration::from_secs(3600);
    for (name, tenant, scope) in [
        ("reader", 1, ""),
        ("editor", 1, "people:email people:write"),
        ("other", 2, "people:email"),
    ] {
        let token = issue(
            &*signer,
            DEMO_ISSUER,
            DEMO_AUDIENCE,
            token_claims(&json!(tenant), scope),
            expires,
        )
        .await?;
        std::fs::write(root.join("tokens").join(format!("{name}.jwt")), token)?;
    }
    println!("Wrote public JWKS and one-hour development tokens under target/diesel-auth.");
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use huskarl_axum::resource_server::core::{
        EndpointUrl, Error,
        crypto::verifier::{JwsVerifier, JwsVerifierPlatform},
        platform::MaybeSendBoxFuture,
    };
    pub struct Tokens {
        pub reader: String,
        pub editor: String,
        pub other: String,
        pub invalid: Vec<String>,
    }
    pub async fn fixture() -> (Validator, Tokens) {
        let key = PrivateKey::generate(GenerateAlgorithm::Es256, Some("test-key".into())).unwrap();
        let signer = key.select_asymmetric_signer().await;
        let platform = NativeVerifierPlatform;
        let verifier = platform
            .create_verifier_from_jwk(signer.public_key_jwk().into_owned())
            .await
            .unwrap();
        let factory =
            move |_: Option<&EndpointUrl>,
                  _: Arc<dyn JwsVerifierPlatform>|
                  -> MaybeSendBoxFuture<'static, Result<Arc<dyn JwsVerifier>, Error>> {
                let verifier = verifier.clone();
                Box::pin(async move { Ok(verifier) })
            };
        let validator = validator(DEMO_ISSUER, DEMO_AUDIENCE, None, factory)
            .await
            .unwrap();
        let expires = SystemTime::now() + Duration::from_secs(3600);
        let reader = issue(
            &*signer,
            DEMO_ISSUER,
            DEMO_AUDIENCE,
            token_claims(&json!(1), ""),
            expires,
        )
        .await
        .unwrap();
        let editor = issue(
            &*signer,
            DEMO_ISSUER,
            DEMO_AUDIENCE,
            token_claims(&json!(1), "people:email people:write"),
            expires,
        )
        .await
        .unwrap();
        let other = issue(
            &*signer,
            DEMO_ISSUER,
            DEMO_AUDIENCE,
            token_claims(&json!(2), "people:email"),
            expires,
        )
        .await
        .unwrap();
        let invalid = invalid_tokens(&*signer, expires).await;
        (
            validator,
            Tokens {
                reader,
                editor,
                other,
                invalid,
            },
        )
    }
    async fn invalid_tokens(signer: &dyn AsymmetricJwsSigner, expires: SystemTime) -> Vec<String> {
        let wrong_key =
            PrivateKey::generate(GenerateAlgorithm::Es256, Some("test-key".into())).unwrap();
        let wrong_signer = wrong_key.select_asymmetric_signer().await;
        let mut invalid = vec![
            "not-a-jwt".into(),
            issue(
                &*wrong_signer,
                DEMO_ISSUER,
                DEMO_AUDIENCE,
                token_claims(&json!(1), "people:write"),
                expires,
            )
            .await
            .unwrap(),
            issue(
                signer,
                DEMO_ISSUER,
                DEMO_AUDIENCE,
                token_claims(&json!(1), "people:write"),
                SystemTime::now() - Duration::from_secs(3600),
            )
            .await
            .unwrap(),
            issue(
                signer,
                "https://wrong.example",
                DEMO_AUDIENCE,
                token_claims(&json!(1), "people:write"),
                expires,
            )
            .await
            .unwrap(),
            issue(
                signer,
                DEMO_ISSUER,
                "wrong-audience",
                token_claims(&json!(1), "people:write"),
                expires,
            )
            .await
            .unwrap(),
        ];
        for tenant in [json!(null), json!(0), json!(-1), json!("1")] {
            invalid.push(
                issue(
                    signer,
                    DEMO_ISSUER,
                    DEMO_AUDIENCE,
                    token_claims(&tenant, "people:write"),
                    expires,
                )
                .await
                .unwrap(),
            );
        }
        invalid.push(
            issue(
                signer,
                DEMO_ISSUER,
                DEMO_AUDIENCE,
                json!({"client_id":"gqlift-example-client","scope":"people:write"}),
                expires,
            )
            .await
            .unwrap(),
        );
        invalid
    }
}
