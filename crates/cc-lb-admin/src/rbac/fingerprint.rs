use std::collections::BTreeSet;

use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig};
use sha2::{Digest, Sha256};

use crate::auth::cloudflare_access::configured_issuer;

const DOMAIN: &str = "cc-lb-admin-admission-v1";

#[derive(Debug, thiserror::Error)]
pub enum AdmissionProfileError {
    #[error("the effective admin admission profile has no providers")]
    Empty,
    #[error("the admin admission profile cannot contain multiple static bearer providers")]
    MultipleStaticTokens,
}

#[derive(Debug)]
pub struct AdmissionProfile {
    fingerprint: String,
    human_issuers: BTreeSet<String>,
}

type ProviderRecord<'a> = (
    &'a str,
    &'static str,
    String,
    Option<&'a str>,
    Vec<&'a str>,
    Option<&'a str>,
);

impl AdmissionProfile {
    pub fn from_config(config: &AdminAuthConfig) -> Result<Self, AdmissionProfileError> {
        if config.providers.is_empty() {
            return Err(AdmissionProfileError::Empty);
        }
        let mut static_token = false;
        let mut human_issuers = BTreeSet::new();
        let mut providers: Vec<ProviderRecord<'_>> = Vec::with_capacity(config.providers.len());
        for provider in &config.providers {
            match provider {
                AdminAuthProviderConfig::StaticToken { id, token_env } => {
                    if static_token {
                        return Err(AdmissionProfileError::MultipleStaticTokens);
                    }
                    static_token = true;
                    providers.push((
                        id,
                        "static_token",
                        "authorization".to_owned(),
                        None,
                        Vec::new(),
                        Some(token_env),
                    ));
                }
                AdminAuthProviderConfig::CloudflareAccess {
                    id,
                    team_domain,
                    audiences,
                    header,
                } => {
                    let issuer = configured_issuer(team_domain);
                    human_issuers.insert(issuer.to_owned());
                    let mut audiences: Vec<&str> = audiences.iter().map(String::as_str).collect();
                    audiences.sort_unstable();
                    audiences.dedup();
                    providers.push((
                        id,
                        "cloudflare_access",
                        header.to_ascii_lowercase(),
                        Some(issuer),
                        audiences,
                        None,
                    ));
                }
            }
        }
        providers.sort_unstable_by_key(|row| row.0);
        // Strings, nulls and arrays only: no object key ordering or number encoding.
        let canonical =
            serde_json::to_vec(&(DOMAIN, providers)).expect("serialize admission profile");
        Ok(Self {
            fingerprint: hex::encode(Sha256::digest(canonical)),
            human_issuers,
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn matches(&self, stored: Option<&str>) -> bool {
        stored == Some(self.fingerprint())
    }

    pub(crate) fn human_enabled(&self) -> bool {
        !self.human_issuers.is_empty()
    }

    pub(crate) fn admits_humans_from(&self, authority: &str) -> bool {
        self.human_issuers.contains(authority)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access() -> AdminAuthProviderConfig {
        AdminAuthProviderConfig::CloudflareAccess {
            id: "a".into(),
            team_domain: "https://Team.Example//".into(),
            audiences: vec!["é".into(), "aud\n".into(), "😀".into(), "é".into()],
            header: "Cf-Access-JWT-Assertion".into(),
        }
    }

    fn token(id: &str, selector: &str) -> AdminAuthProviderConfig {
        AdminAuthProviderConfig::StaticToken {
            id: id.into(),
            token_env: selector.into(),
        }
    }

    fn hash(providers: Vec<AdminAuthProviderConfig>) -> String {
        AdmissionProfile::from_config(&AdminAuthConfig { providers })
            .unwrap()
            .fingerprint
    }

    #[test]
    fn m_hash_canonicalizes_without_resolving_the_selector() {
        let bearer = token("b", "TEST_SELECTOR");
        let original = hash(vec![bearer.clone(), access()]);
        assert_eq!(
            original,
            "8f5eae4c5b93a20f51cca6b22a57985025107f3b5eee038d17a13401f5c23224"
        );
        let mut variant = access();
        if let AdminAuthProviderConfig::CloudflareAccess {
            team_domain,
            audiences,
            header,
            ..
        } = &mut variant
        {
            team_domain.pop();
            audiences.reverse();
            audiences.dedup();
            *header = header.to_ascii_lowercase();
        }
        assert_eq!(hash(vec![variant, bearer]), original);
        // The selector need not even resolve to build the fingerprint.
        let profile = AdmissionProfile::from_config(&AdminAuthConfig {
            providers: vec![token("b", "./unresolved/../admin-secret")],
        })
        .unwrap();
        assert!(!profile.matches(None));
        assert_ne!(
            profile.fingerprint(),
            hash(vec![token("b", "./admin-secret")])
        );
    }

    #[test]
    fn m_hash_distinguishes_each_admission_field() {
        let original = hash(vec![access()]);
        for field in ["id", "issuer", "audiences", "header", "kind"] {
            let mut variant = access();
            let AdminAuthProviderConfig::CloudflareAccess {
                id,
                team_domain,
                audiences,
                header,
            } = &mut variant
            else {
                unreachable!()
            };
            match field {
                "id" => *id = "different".into(),
                "issuer" => *team_domain = "https://team.example".into(),
                "audiences" => audiences.push("different".into()),
                "header" => *header = "other-header".into(),
                "kind" => variant = token("a", "TEST_SELECTOR"),
                _ => unreachable!(),
            }
            assert_ne!(hash(vec![variant]), original, "changed {field}");
        }
        assert!(matches!(
            AdmissionProfile::from_config(&AdminAuthConfig {
                providers: vec![token("a", "FIRST"), token("b", "SECOND")]
            }),
            Err(AdmissionProfileError::MultipleStaticTokens)
        ));
    }
}
