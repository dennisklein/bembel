//! JWTs of trusted issuers, for example Kubernetes service accounts and CI
//! jobs. Each issuer is a separate trust; a pattern maps `sub` to a
//! service. See `design/access#login`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use bembel_core::config::TrustedIssuer;
use bembel_core::id::from_uuid;
use bembel_core::{
    Actor, AuthKind, Code, Origin, Problem, Result, SubjectId, SubjectKind, Timestamp, TokenKind,
};
use bembel_engine::Engine;
use bembel_store::{Conn, DbResultExt};
use regex::Regex;
use serde_json::Value;

use super::oidc::Provider;
use super::store;

fn invalid(detail: impl Into<String>) -> Problem {
    Problem::new(Code::AuthInvalidToken).detail(detail)
}

/// True when the whole `sub` matches the pattern.
fn matches(pattern: &str, sub: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache
        .entry(pattern.to_owned())
        .or_insert_with(|| Regex::new(&format!("^(?:{pattern})$")).ok())
        .as_ref()
        .is_some_and(|re| re.is_match(sub))
}

/// The service name of a `sub` by the first matching pattern of the issuer.
pub fn service_of<'a>(issuer: &'a TrustedIssuer, sub: &str) -> Option<&'a str> {
    issuer
        .subjects
        .iter()
        .find(|map| matches(&map.pattern, sub))
        .map(|map| map.service.as_str())
}

/// The actor of a JWT of a trusted issuer.
pub async fn actor(engine: &Engine, conn: &mut Conn, jwt: &str, now: Timestamp) -> Result<Actor> {
    let unchecked: Value = jsonwebtoken::dangerous::insecure_decode_claims(jwt)
        .map_err(|_| invalid("the bearer value is no token"))?;
    let iss = unchecked["iss"].as_str().unwrap_or_default();
    let trust = engine
        .config
        .auth
        .trusted_issuers
        .iter()
        .find(|t| t.issuer == iss)
        .ok_or_else(|| invalid("the issuer is not trusted"))?;
    let provider = Provider::get(&trust.issuer, &trust.discovery_url);
    let claims = provider
        .verify(jwt, &trust.audience, now)
        .await
        .map_err(|e| {
            tracing::info!(issuer = trust.issuer, error = %e, "a JWT fails the check");
            invalid("the token fails the check")
        })?;
    let sub = claims["sub"].as_str().unwrap_or_default();
    let name = service_of(trust, sub).ok_or_else(|| invalid("no service for the subject"))?;
    let (id, disabled) = store::service_by_name(conn, name)
        .await
        .db()?
        .ok_or_else(|| invalid("the service does not exist"))?;
    if disabled {
        return Err(invalid("the service is disabled"));
    }
    Ok(Actor {
        subject: SubjectId::new(SubjectKind::Service, from_uuid(id)),
        acts_for: None,
        auth: AuthKind::Jwt,
        origin: Origin::Cli,
        scopes: TokenKind::Service
            .allowed_scopes()
            .iter()
            .copied()
            .collect(),
        spaces: None,
        record: None,
        call_id: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::config::SubjectMap;

    #[test]
    fn subjects_map_to_services_by_whole_match() {
        let issuer = TrustedIssuer {
            issuer: "https://kubernetes.default.svc".into(),
            audience: "bembel".into(),
            discovery_url: String::new(),
            subjects: vec![
                SubjectMap {
                    pattern: "system:serviceaccount:ci:.*".into(),
                    service: "ci".into(),
                },
                SubjectMap {
                    pattern: "system:serviceaccount:dns:puller".into(),
                    service: "dns-puller".into(),
                },
            ],
        };
        assert_eq!(
            service_of(&issuer, "system:serviceaccount:ci:runner"),
            Some("ci")
        );
        assert_eq!(
            service_of(&issuer, "system:serviceaccount:dns:puller"),
            Some("dns-puller")
        );
        assert_eq!(
            service_of(&issuer, "x:system:serviceaccount:dns:puller"),
            None
        );
        assert_eq!(
            service_of(&issuer, "system:serviceaccount:dns:puller2"),
            None
        );
    }
}
