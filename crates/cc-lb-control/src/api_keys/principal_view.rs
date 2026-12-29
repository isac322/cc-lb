use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cc_lb_domain::{OpenaiOauthCompatOverride, Provider, TerminalStrategy};
use cc_lb_routing::FilterPlugin;
use cc_lb_storage_api::principal::Limit as DbLimit;
use cc_lb_storage_api::{CacheKeepaliveConfig, PrincipalKind as DbPrincipalKind, PrincipalRecord};
use cc_lb_upstream::UpstreamDialect;
use globset::{Glob, GlobSet, GlobSetBuilder};
use uuid::Uuid;

use crate::api_keys::types::Limit;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrincipalStatus {
    Active,
    Disabled,
    Missing,
}

#[derive(Clone)]
pub struct RouterPipelineCache {
    pub user_filters: Vec<Arc<dyn FilterPlugin>>,
    pub terminal: TerminalStrategy,
    pub instantiation_error: Option<Arc<str>>,
    /// Provider-specific chains constructed from validated plugin exports.
    /// `None` is used by native, provider-independent filter pipelines.
    pub provider_filters: Option<ProviderFilterChains>,
}

#[derive(Clone, Default)]
pub struct ProviderFilterChains {
    pub anthropic: Vec<Arc<dyn FilterPlugin>>,
    pub openai: Vec<Arc<dyn FilterPlugin>>,
    pub gemini: Vec<Arc<dyn FilterPlugin>>,
    pub xai: Vec<Arc<dyn FilterPlugin>>,
    pub muse: Vec<Arc<dyn FilterPlugin>>,
}

impl ProviderFilterChains {
    pub fn get(&self, provider: Provider) -> &[Arc<dyn FilterPlugin>] {
        match provider {
            Provider::Anthropic => &self.anthropic,
            Provider::Openai => &self.openai,
            Provider::Gemini => &self.gemini,
            Provider::Xai => &self.xai,
            Provider::Muse => &self.muse,
        }
    }

    pub fn get_mut(&mut self, provider: Provider) -> &mut Vec<Arc<dyn FilterPlugin>> {
        match provider {
            Provider::Anthropic => &mut self.anthropic,
            Provider::Openai => &mut self.openai,
            Provider::Gemini => &mut self.gemini,
            Provider::Xai => &mut self.xai,
            Provider::Muse => &mut self.muse,
        }
    }
}

impl RouterPipelineCache {
    pub fn empty(terminal: TerminalStrategy) -> Self {
        Self {
            user_filters: Vec::new(),
            terminal,
            instantiation_error: None,
            provider_filters: None,
        }
    }

    pub fn filters_for(&self, provider: Provider) -> &[Arc<dyn FilterPlugin>] {
        self.provider_filters
            .as_ref()
            .map_or(self.user_filters.as_slice(), |chains| chains.get(provider))
    }
}

#[derive(Clone)]
pub enum DialectCache {
    Inherit,
    Explicit(ShapePluginCache),
    /// Complete dialects, including native request shaping for response-only plugins.
    PerUpstream(HashMap<Uuid, Arc<dyn UpstreamDialect>>),
    /// The attached shape plugin cannot run; requests for `providers` fail
    /// closed while other providers continue native shaping.
    InstantiationFailed {
        reason: String,
        providers: FailedShapeProviders,
    },
}

/// Providers whose requests an unusable shape plugin would have shaped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailedShapeProviders {
    /// The plugin's own declaration is missing or unreadable.
    All,
    /// Every declared hook was readable. May be empty: a plugin with only
    /// no-op hooks shapes nothing.
    Only(Vec<Provider>),
}

impl FailedShapeProviders {
    fn contains(&self, provider: Provider) -> bool {
        match self {
            Self::All => true,
            Self::Only(providers) => providers.contains(&provider),
        }
    }
}

#[derive(Clone)]
pub struct ShapePluginCache {
    pub dialect: Arc<dyn UpstreamDialect>,
}

pub type PrincipalRoutingArtifacts = (Option<Arc<RouterPipelineCache>>, DialectCache);

#[derive(Debug)]
pub struct PrincipalView {
    specs: HashMap<String, PrincipalSpecCached>,
    name_aliases: HashMap<String, String>,
    federation_verifier: Option<Arc<cc_lb_oidc::FederatedTokenVerifier>>,
    proxy_auth_headers: Arc<[http::HeaderName]>,
    strip_proxy_headers: Arc<[http::HeaderName]>,
    federation_fingerprint: u64,
}

pub struct PrincipalSpecCached {
    id: String,
    principal_kind: DbPrincipalKind,
    allowed_models: GlobSet,
    allowed_models_exact: HashSet<String>,
    allowed_upstreams: Vec<Uuid>,
    default_limits: Vec<Limit>,
    enabled: bool,
    router_pipeline: Option<Arc<RouterPipelineCache>>,
    default_router_pipeline: Arc<RouterPipelineCache>,
    dialect: DialectCache,
    cache_keepalive: Option<Arc<CacheKeepaliveConfig>>,
    openai_oauth_compat: Option<OpenaiOauthCompatOverride>,
}

impl PrincipalView {
    pub fn for_tests(
        principal_id: &str,
        enabled: bool,
        allowed_models: Vec<String>,
        default_limits: Vec<DbLimit>,
        mut principal_chains: HashMap<String, PrincipalRoutingArtifacts>,
    ) -> Self {
        let principal = PrincipalRecord {
            id: uuid::Uuid::new_v4(),
            name: principal_id.to_owned(),
            kind: DbPrincipalKind::Machine,
            allowed_models,
            allowed_upstreams: vec![],
            default_limits,
            enabled,
            deleted_at_unix_secs: None,
            revision: 1,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
            router_terminal_strategy: Default::default(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        };
        principal_chains
            .entry(principal_id.to_owned())
            .or_insert((None, DialectCache::Inherit));
        Self::from_db(&[principal], principal_chains)
    }

    pub fn from_db(
        principals: &[PrincipalRecord],
        mut principal_chains: HashMap<String, PrincipalRoutingArtifacts>,
    ) -> Self {
        let mut name_aliases = HashMap::new();
        let specs = principals
            .iter()
            .filter(|principal| principal.deleted_at_unix_secs.is_none())
            .map(|principal| {
                let mut exact = HashSet::new();
                let mut builder = GlobSetBuilder::new();

                for model in &principal.allowed_models {
                    if is_glob_pattern(model) {
                        match Glob::new(model) {
                            Ok(glob) => {
                                builder.add(glob);
                            }
                            Err(_) => {
                                exact.insert(model.clone());
                            }
                        }
                    } else {
                        exact.insert(model.clone());
                    }
                }

                let allowed_models = builder.build().unwrap_or_else(|_| {
                    GlobSetBuilder::new()
                        .build()
                        .unwrap_or_else(|_| unreachable!("empty glob set builds"))
                });
                let principal_id = principal.name.clone();
                name_aliases.insert(principal.id.to_string(), principal_id.clone());
                let (router_pipeline, dialect) = principal_chains
                    .remove(&principal_id)
                    .unwrap_or((None, DialectCache::Inherit));
                let default_router_pipeline = Arc::new(RouterPipelineCache::empty(
                    principal.router_terminal_strategy.clone(),
                ));

                let cache_keepalive = principal
                    .cache_keepalive
                    .clone()
                    .filter(|cfg| cfg.enabled)
                    .map(Arc::new);
                let cached = PrincipalSpecCached {
                    id: principal_id.clone(),
                    principal_kind: principal.kind,
                    allowed_models,
                    allowed_models_exact: exact,
                    allowed_upstreams: principal.allowed_upstreams.clone(),
                    default_limits: principal.default_limits.clone(),
                    enabled: principal.enabled,
                    router_pipeline,
                    default_router_pipeline,
                    dialect,
                    cache_keepalive,
                    openai_oauth_compat: principal.openai_oauth_compat,
                };

                (principal_id, cached)
            })
            .collect();

        Self {
            specs,
            name_aliases,
            federation_verifier: None,
            proxy_auth_headers: Arc::from([]),
            strip_proxy_headers: Arc::from([]),
            federation_fingerprint: 0,
        }
    }

    pub fn with_federation_verifier(
        mut self,
        verifier: Arc<cc_lb_oidc::FederatedTokenVerifier>,
    ) -> Self {
        self.federation_verifier = Some(verifier);
        self
    }

    pub fn with_proxy_auth_headers(
        self,
        headers: Vec<http::HeaderName>,
        federation_fingerprint: u64,
    ) -> Self {
        let strip_headers = headers.clone();
        self.with_proxy_headers(headers, strip_headers, federation_fingerprint)
    }

    pub fn with_proxy_headers(
        mut self,
        auth_headers: Vec<http::HeaderName>,
        strip_headers: Vec<http::HeaderName>,
        federation_fingerprint: u64,
    ) -> Self {
        self.proxy_auth_headers = Arc::from(auth_headers);
        self.strip_proxy_headers = Arc::from(strip_headers);
        self.federation_fingerprint = federation_fingerprint;
        self
    }

    pub fn federation_verifier(&self) -> Option<&cc_lb_oidc::FederatedTokenVerifier> {
        self.federation_verifier.as_deref()
    }

    pub fn proxy_auth_headers(&self) -> &[http::HeaderName] {
        &self.proxy_auth_headers
    }

    pub fn strip_proxy_headers(&self) -> &[http::HeaderName] {
        &self.strip_proxy_headers
    }

    pub fn federation_fingerprint(&self) -> u64 {
        self.federation_fingerprint
    }

    pub fn get(&self, principal_id: &str) -> Option<&PrincipalSpecCached> {
        self.name_aliases
            .get(principal_id)
            .and_then(|canonical_id| self.specs.get(canonical_id))
            .or_else(|| self.specs.get(principal_id))
    }

    pub fn is_model_allowed(&self, principal_id: &str, model: &str) -> bool {
        let Some(spec) = self.get(principal_id) else {
            return false;
        };

        if spec.allowed_models_exact.is_empty() && spec.allowed_models.is_empty() {
            return true;
        }

        spec.allowed_models_exact.contains(model) || spec.allowed_models.is_match(model)
    }
    pub fn has_model_allowlist(&self, principal_id: &str) -> bool {
        self.get(principal_id).is_some_and(|spec| {
            !spec.allowed_models_exact.is_empty() || !spec.allowed_models.is_empty()
        })
    }

    pub fn principal_status(&self, principal_id: &str) -> PrincipalStatus {
        let Some(spec) = self.get(principal_id) else {
            return PrincipalStatus::Missing;
        };

        if spec.enabled {
            PrincipalStatus::Active
        } else {
            PrincipalStatus::Disabled
        }
    }

    pub fn has_any_active_principal(&self) -> bool {
        self.specs.values().any(|spec| spec.enabled)
    }

    pub fn default_limits(&self, principal_id: &str) -> &[Limit] {
        self.get(principal_id)
            .map(|spec| spec.default_limits.as_slice())
            .unwrap_or(&[])
    }

    pub fn allowed_upstreams(&self, principal_id: &str) -> Option<&[Uuid]> {
        self.get(principal_id)
            .map(PrincipalSpecCached::allowed_upstreams)
    }
}

impl std::fmt::Debug for PrincipalSpecCached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrincipalSpecCached")
            .field("id", &self.id)
            .field("principal_kind", &self.principal_kind)
            .field("allowed_models_exact", &self.allowed_models_exact)
            .field("default_limits", &self.default_limits)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl PrincipalSpecCached {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn principal_kind(&self) -> DbPrincipalKind {
        self.principal_kind
    }

    pub fn allowed_upstreams(&self) -> &[Uuid] {
        &self.allowed_upstreams
    }

    pub fn resolved_pipeline(
        &self,
        global: Option<&Arc<RouterPipelineCache>>,
    ) -> Arc<RouterPipelineCache> {
        self.router_pipeline
            .clone()
            .or_else(|| global.cloned())
            .unwrap_or_else(|| Arc::clone(&self.default_router_pipeline))
    }

    pub fn resolved_dialect(&self, upstream_id: Uuid) -> Option<&Arc<dyn UpstreamDialect>> {
        match &self.dialect {
            DialectCache::Inherit | DialectCache::InstantiationFailed { .. } => None,
            DialectCache::Explicit(cache) => Some(&cache.dialect),
            DialectCache::PerUpstream(dialects) => dialects.get(&upstream_id),
        }
    }

    pub fn dialect_instantiation_error(&self, provider: Provider) -> Option<&str> {
        match &self.dialect {
            DialectCache::InstantiationFailed { reason, providers }
                if providers.contains(provider) =>
            {
                Some(reason.as_str())
            }
            DialectCache::Inherit
            | DialectCache::Explicit(_)
            | DialectCache::PerUpstream(_)
            | DialectCache::InstantiationFailed { .. } => None,
        }
    }

    pub fn cache_keepalive(&self) -> Option<&Arc<CacheKeepaliveConfig>> {
        self.cache_keepalive.as_ref()
    }

    pub fn openai_oauth_compat(&self) -> Option<&OpenaiOauthCompatOverride> {
        self.openai_oauth_compat.as_ref()
    }
}

fn is_glob_pattern(model: &str) -> bool {
    model.chars().any(|ch| matches!(ch, '*' | '?' | '[' | ']'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_domain::{Principal, UpstreamCandidate};
    use cc_lb_routing::{FilterError, FilterOutput, RoutingContext};

    struct StubFilter(&'static str);
    impl FilterPlugin for StubFilter {
        fn filter(
            &self,
            _: &RoutingContext,
            _: &Principal,
            _: &[UpstreamCandidate],
        ) -> Result<FilterOutput, FilterError> {
            unimplemented!("StubFilter({}) is for identity comparison only", self.0)
        }

        fn plugin_id(&self) -> Uuid {
            Uuid::nil()
        }

        fn plugin_name(&self) -> &str {
            self.0
        }
    }

    fn cached(pipeline: Option<Arc<RouterPipelineCache>>) -> PrincipalSpecCached {
        PrincipalSpecCached {
            id: "test".to_owned(),
            principal_kind: DbPrincipalKind::Machine,
            allowed_models: GlobSetBuilder::new().build().unwrap(),
            allowed_models_exact: HashSet::new(),
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            enabled: true,
            router_pipeline: pipeline,
            default_router_pipeline: Arc::new(RouterPipelineCache::empty(
                TerminalStrategy::FirstPick,
            )),
            dialect: DialectCache::Inherit,
            cache_keepalive: None,
            openai_oauth_compat: None,
        }
    }

    #[test]
    fn principal_spec_cached_inherit_resolves_to_global_pipeline() {
        let global = Arc::new(RouterPipelineCache {
            user_filters: vec![Arc::new(StubFilter("global"))],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let spec = cached(None);

        let resolved = spec.resolved_pipeline(Some(&global));

        assert!(
            Arc::ptr_eq(&resolved, &global),
            "inherit must yield the global pipeline handle by identity"
        );
    }

    #[test]
    fn principal_spec_cached_explicit_pipeline_overrides_global() {
        let global = Arc::new(RouterPipelineCache::empty(TerminalStrategy::FirstPick));
        let explicit = Arc::new(RouterPipelineCache {
            user_filters: vec![Arc::new(StubFilter("explicit"))],
            terminal: TerminalStrategy::Random,
            instantiation_error: None,
            provider_filters: None,
        });
        let spec = cached(Some(explicit.clone()));

        let resolved = spec.resolved_pipeline(Some(&global));

        assert!(Arc::ptr_eq(&resolved, &explicit));
        assert!(!Arc::ptr_eq(&resolved, &global));
    }

    #[test]
    fn principal_view_get_prefers_uuid_alias_over_colliding_display_name() {
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let principal_a = PrincipalRecord {
            id: u1,
            name: "alice".to_owned(),
            kind: DbPrincipalKind::Machine,
            allowed_models: vec!["claude-a".to_owned()],
            allowed_upstreams: vec![],
            default_limits: vec![],
            enabled: true,
            deleted_at_unix_secs: None,
            revision: 1,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
            router_terminal_strategy: Default::default(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        };
        let principal_b = PrincipalRecord {
            id: u2,
            name: u1.to_string(),
            kind: DbPrincipalKind::Human,
            allowed_models: vec!["claude-b".to_owned()],
            allowed_upstreams: vec![],
            default_limits: vec![],
            enabled: false,
            deleted_at_unix_secs: None,
            revision: 1,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
            router_terminal_strategy: Default::default(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        };

        let view = PrincipalView::from_db(&[principal_a, principal_b], HashMap::new());
        let resolved_a = view.get(&u1.to_string()).expect("uuid alias must resolve");
        assert_eq!(resolved_a.id(), "alice");
        assert!(resolved_a.enabled);
        assert!(view.is_model_allowed(&u1.to_string(), "claude-a"));
        assert!(!view.is_model_allowed(&u1.to_string(), "claude-b"));

        let resolved_b = view.get(&u2.to_string()).expect("second uuid must resolve");
        assert_eq!(resolved_b.id(), u1.to_string());
        assert!(!resolved_b.enabled);
    }
}
