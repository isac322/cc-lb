use super::*;
use cc_lb_control::gemini_cache::GeminiIndex;
use cc_lb_control::{PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike};
use cc_lb_storage_api::{GeminiCacheHint, PromptCacheObservationRecord};
use rand::{RngExt, SeedableRng, rngs::StdRng};

const PATH: &str = "/v1beta/models/gemini-helium:generateContent";

#[derive(Default)]
struct GeminiSink {
    index: GeminiIndex,
    hints: Mutex<Vec<GeminiCacheHint>>,
}

impl PromptCacheObservationSinkLike for GeminiSink {
    fn enqueue(
        &self,
        _: PromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        panic!("Gemini must publish provider-native observations")
    }

    fn gemini_index(&self) -> Option<&GeminiIndex> {
        Some(&self.index)
    }
    fn enqueue_gemini(
        &self,
        hint: GeminiCacheHint,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        self.hints.lock().unwrap().push(hint);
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
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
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
        .prompt_cache_observation_sink(sink.clone())
        .build();
    let answer = json!({"role":"model", "parts":[{"text":"Ready"}]});
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(json!({
            "candidates":[{"content":answer, "finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":8192, "candidatesTokenCount":1, "totalTokenCount":8193}
        }));
        7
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
    let input = sink.hints.lock().unwrap()[0].clone();
    assert_eq!(input.upstream_id, first);
    assert_eq!(input.read_tokens, None);
    assert_eq!(
        sink.index
            .get(&input.scope, &input.prefix, TEST_NOW_UNIX_SECS * 1000)
            .as_deref(),
        Some(&input)
    );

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

    let mut different_thinking = continuation.clone();
    different_thinking["generationConfig"] = json!({"thinkingConfig":{"thinkingLevel":"HIGH"}});
    let mut json_output = continuation.clone();
    json_output["generationConfig"] = json!({"responseMimeType":"application/json"});
    // No observation store is installed. Only the exact append should
    // override the seeded random choice.
    for body in [
        &divergent,
        &changed,
        &different_thinking,
        &json_output,
        &continuation,
    ] {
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
            (second_url.clone(), different_thinking),
            (second_url.clone(), json_output),
            (first_url, continuation.clone()),
            (second_url, continuation),
        ]
    );
}
