//! Catalog discovery for Vertex upstreams that allow several locations.
use std::sync::{Arc, Mutex};

use ::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use async_trait::async_trait;
use axum::Router;
use cc_lb_control::DynamicViewBuilder;
use cc_lb_control::model_support::ModelSupport;
use cc_lb_domain::{VertexTarget, VertexUpstreamConfig};
use cc_lb_signers::{VertexCredentialSource, VertexSigner};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{MetaStore, UpstreamStore};
use cc_lb_upstream::{ApiKeyAwareSignerFactory, Signer, SignerError, SignerFactory};
use url::Url;
use uuid::Uuid;

use super::support::{FailingPusher, Fixture};

/// Signs like production, with the location as the credential so the server
/// can tell locations apart behind one loopback origin.
#[derive(Clone)]
struct LocationSigners(UpstreamRecord);

impl ApiKeyAwareSignerFactory for LocationSigners {
    fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
        Arc::new(self.clone())
    }
}

#[async_trait]
impl SignerFactory for LocationSigners {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        panic!("discovery must name a location")
    }

    async fn build_for_vertex_location(
        &self,
        _upstream: &cc_lb_domain::Upstream,
        location: &str,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        let config = self.0.vertex.as_ref().unwrap().at(location).unwrap();
        Ok(Arc::new(VertexSigner::new(
            &self.0.id.to_string(),
            self.0.kind,
            config,
            self.0.base_url.clone(),
            None,
            VertexCredentialSource::ApiKey(HeaderValue::from_str(location).unwrap()),
        )))
    }
}

type Calls = Arc<Mutex<Vec<(String, String)>>>;

/// `global` answers in two pages, `us` in one, and `eu` refuses.
async fn catalog_server(calls: Calls) -> (Url, tokio::task::JoinHandle<()>) {
    let router = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let calls = calls.clone();
        async move {
            let location = headers["x-goog-api-key"].to_str().unwrap().to_owned();
            calls
                .lock()
                .unwrap()
                .push((location.clone(), uri.to_string()));
            let body = match (location.as_str(), uri.query().unwrap_or_default()) {
                ("global", query) if !query.contains("pageToken") => {
                    r#"{"publisherModels":[{"name":"publishers/google/models/a","versionId":"1"}],"nextPageToken":"p&2"}"#
                }
                ("global", _) => {
                    r#"{"publisherModels":[{"name":"publishers/google/models/b"}]}"#
                }
                ("us", _) => {
                    r#"{"publisherModels":[{"name":"publishers/google/models/b"},{"name":"publishers/google/models/c"}]}"#
                }
                _ => return (StatusCode::FORBIDDEN, "{}"),
            };
            (StatusCode::OK, body)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, task)
}

async fn vertex_upstream(
    fixture: &Fixture,
    kind: UpstreamKind,
    base_url: Url,
    fallbacks: &[&str],
) -> UpstreamRecord {
    let id = Uuid::new_v4();
    let mut upstream = UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            id,
            name: format!("vertex-{id}"),
            kind,
            base_url: None,
            api_key_ciphertext: Some(vec![1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: Some(VertexUpstreamConfig {
                target: VertexTarget::Regional {
                    project_id: "project-123".into(),
                    location: "global".into(),
                },
                api_version: Default::default(),
                fallback_locations: fallbacks.iter().map(|name| Box::from(*name)).collect(),
            }),
            vertex_credential_type: (kind == UpstreamKind::VertexCredential)
                .then_some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    // Storage forbids a custom origin next to fallbacks. Only the served copy
    // points at the loopback server.
    upstream.base_url = Some(base_url);
    let holder = fixture.dynamic_view();
    holder.store(
        DynamicViewBuilder::from_view(&holder.load())
            .signer_factory(Arc::new(LocationSigners(upstream.clone())))
            .upstream_records(vec![upstream.clone()])
            .build(),
    );
    upstream
}

#[tokio::test]
async fn qa_loc_discovery_reads_each_allowed_location_completely_and_shares_the_result() {
    let calls = Calls::default();
    let (base_url, server) = catalog_server(calls.clone()).await;
    let fixture = Fixture::new().await;
    let upstream = vertex_upstream(
        &fixture,
        UpstreamKind::VertexCredential,
        base_url,
        &["us", "eu"],
    )
    .await;
    let dispatch = fixture.dispatch(Arc::new(FailingPusher));
    let view = fixture.dynamic_view().load();
    dispatch
        .refresh_upstream_model_support(&view, &upstream)
        .await;
    server.abort();

    let mut calls = calls.lock().unwrap().clone();
    calls.sort();
    let path = "/v1beta1/publishers/google/models?pageSize=100";
    assert_eq!(
        calls,
        [
            ("eu".to_owned(), path.to_owned()),
            ("global".to_owned(), path.to_owned()),
            ("global".to_owned(), format!("{path}&pageToken=p%262")),
            ("us".to_owned(), path.to_owned()),
        ]
    );
    let now = cc_lb_clock::unix_secs(std::time::SystemTime::now());
    let ids = |support: &ModelSupport| {
        support.vertex_listing(&upstream, now).map(|listing| {
            listing
                .models
                .into_iter()
                .map(|(model, served)| (model.id, served))
                .collect::<Vec<_>>()
        })
    };
    let expected = Some(vec![
        ("a".to_owned(), true),
        ("b".to_owned(), true),
        ("c".to_owned(), true),
    ]);
    assert_eq!(
        ids(&view.model_support),
        expected,
        "one failure is isolated"
    );

    // Another replica reads the stored snapshot instead of asking Google.
    let replica = ModelSupport::default();
    cc_lb_control::model_support::restore(
        fixture.storage.as_ref() as &dyn MetaStore,
        std::slice::from_ref(&upstream),
        &replica,
    )
    .await;
    assert_eq!(ids(&replica), expected);
}

#[tokio::test]
async fn qa_loc_discovery_leaves_single_location_and_api_key_upstreams_alone() {
    for (kind, fallbacks) in [
        (UpstreamKind::VertexCredential, &[][..]),
        (UpstreamKind::VertexApiKey, &["us"][..]),
    ] {
        let calls = Calls::default();
        let (base_url, server) = catalog_server(calls.clone()).await;
        let fixture = Fixture::new().await;
        let upstream = vertex_upstream(&fixture, kind, base_url, fallbacks).await;
        let dispatch = fixture.dispatch(Arc::new(FailingPusher));
        let view = fixture.dynamic_view().load();
        dispatch
            .refresh_upstream_model_support(&view, &upstream)
            .await;
        server.abort();
        assert!(calls.lock().unwrap().is_empty(), "{kind:?}");
    }
}
