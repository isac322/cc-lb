use super::*;
use cc_lb_control::{PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike};
use cc_lb_storage_api::{
    PromptCacheObservationRecord, PromptCacheObservationStore, ProviderPromptCacheObservationRecord,
};
use rand::{RngExt, SeedableRng, rngs::StdRng};

const PATH: &str = "/v1beta/models/gemini-helium:generateContent";

// Drain at the response boundary so the next request sees committed observations,
// without relying on scheduling of the server's asynchronous writer.
#[derive(Default)]
struct GeminiSink(Mutex<Vec<ProviderPromptCacheObservationRecord>>);

impl PromptCacheObservationSinkLike for GeminiSink {
    fn enqueue(
        &self,
        _: PromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        panic!("Gemini must publish provider-native observations")
    }

    fn enqueue_provider(
        &self,
        record: ProviderPromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        self.0.lock().unwrap().push(record);
        Ok(())
    }
}

fn seed_for_index(index: usize) -> [u8; 32] {
    (0..=u8::MAX)
        .map(|byte| [byte; 32])
        .find(|seed| StdRng::from_seed(*seed).random_range(0..2usize) == index)
        .expect("seed for two-way random terminal")
}

async fn generate(proxy: &Lifecycle, body: &Value) {
    let request = provider_request(cc_lb_domain::Provider::Gemini, PATH, body.clone());
    let response = handle_authenticated(proxy, request).await.unwrap();
    let (status, _, bytes) = collect_body(response).await;
    assert_eq!(status, StatusCode::OK, "{bytes:?}");
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["candidates"][0]["finishReason"], "STOP");
    assert_eq!(response["usageMetadata"]["promptTokenCount"], 8192);
    assert!(
        response["usageMetadata"]
            .get("cachedContentTokenCount")
            .is_none()
    );
}

#[tokio::test]
async fn sessionless_helium_prefers_successful_input_only_for_healthy_continuations() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let store = Arc::new(
        crate::common::templated_sqlite_storage(&dir.path().join("helium.sqlite"), clock.clone())
            .await
            .unwrap(),
    );
    let sink = Arc::new(GeminiSink::default());
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let principal = sub_pref_view_with_terminal(cc_lb_domain::TerminalStrategy::Random);
    let authn = TestAuthn::with_principal_view(TestState::default(), principal.clone());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal)
        .upstream_records(vec![
            gemini_upstream_record(first, "first", true),
            gemini_upstream_record(second, "second", true),
        ])
        .prompt_cache_observation_store(store.clone())
        .prompt_cache_observation_sink(sink.clone())
        .build();
    let answer = json!({"role":"model", "parts":[{"text":"Ready"}]});
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(json!({
            "candidates":[{"content":answer, "finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":8192, "candidatesTokenCount":1, "totalTokenCount":8193}
        }));
        5
    ]);
    let mut proxy = Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        dispatch.clone(),
        LifecycleConfig::default(),
        clock,
    )
    .with_terminal_rng_seed(seed_for_index(0));
    let initial = json!({
        "systemInstruction":{"parts":[{"text":"Review the repository"}]},
        "contents":[{"role":"user", "parts":[{"text":"Inspect the following module.\n".repeat(1400)}]}]
    });
    generate(&proxy, &initial).await;
    let records = std::mem::take(&mut *sink.0.lock().unwrap());
    let input = records
        .iter()
        .find(|r| r.boundary == "input-v2")
        .expect("completed Gemini input");
    assert_eq!(input.upstream_id, first);
    assert_eq!(input.observed_cached_tokens, None);
    for record in &records {
        store.upsert_provider_observation(record).await.unwrap();
    }
    let active = store
        .list_active_gemini_prefixes(
            &[(first, input.isolation_scope.clone())],
            "gemini-helium",
            std::slice::from_ref(&input.identity_hash),
            TEST_NOW_UNIX_SECS,
        )
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].observed_cached_tokens, None);

    let mut continuation = initial.clone();
    continuation["contents"].as_array_mut().unwrap().extend([
        answer,
        json!({"role":"user", "parts":[{"text":"Explain the public API"}]}),
    ]);
    let mut divergent = continuation.clone();
    divergent["contents"][0]["parts"][0]["text"] =
        json!("Inspect a different module.\n".repeat(1400));
    let mut changed = continuation.clone();
    changed["systemInstruction"]["parts"][0]["text"] = json!("Translate the repository");

    // Keep the same persisted snapshot. Ordinary Random chooses second, including
    // on both controls. Only the exact append should override that decision.
    for body in [&divergent, &changed, &continuation] {
        proxy = proxy.with_terminal_rng_seed(seed_for_index(1));
        generate(&proxy, body).await;
    }
    proxy
        .upstream_availability()
        .record_rate_limit(first, Duration::from_secs(60));
    proxy = proxy.with_terminal_rng_seed(seed_for_index(0));
    generate(&proxy, &continuation).await;

    let first_url = format!("http://first.local{PATH}");
    let second_url = format!("http://second.local{PATH}");
    assert_eq!(
        dispatch.captured_requests(),
        vec![
            (first_url.clone(), initial),
            (second_url.clone(), divergent),
            (second_url.clone(), changed),
            (first_url, continuation.clone()),
            (second_url, continuation),
        ]
    );
}
