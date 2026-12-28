use super::*;
use cc_lb_control::gemini_cache::GeminiIndex;
use cc_lb_control::{PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike};
use cc_lb_storage_api::{GeminiCacheHint, PromptCacheObservationRecord};
use rand::{RngExt, SeedableRng, rngs::StdRng};

const PATH: &str = "/v1beta/models/gemini-helium:generateContent";

// Independent synthetic provider: only an exact earlier input on the actual
// destination counts. No access to the engine's cache index or predictions.
#[derive(Default)]
struct ProjectReplay {
    state: Mutex<HashMap<String, Vec<Value>>>,
    calls: Mutex<Vec<(String, usize, usize)>>,
}

#[async_trait]
impl UpstreamDispatch for ProjectReplay {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let project = request.url().to_string();
        let body: Value = serde_json::from_slice(request.body()).unwrap();
        let input = body["contents"].as_array().unwrap();
        let prompt = 8800 + 1000 * (input.len() / 2);
        let mut state = self.state.lock().unwrap();
        let previous = state.entry(project.clone()).or_default();
        let read = if !previous.is_empty() && input.starts_with(previous) {
            let old = 8800 + 1000 * (previous.len() / 2);
            if prompt - old >= 2050 {
                old
            } else {
                old - 2050
            }
        } else {
            0
        };
        previous.clone_from(input);
        self.calls.lock().unwrap().push((project, prompt, read));
        let mut usage =
            json!({"promptTokenCount":prompt,"candidatesTokenCount":1,"totalTokenCount":prompt+1});
        if read > 0 {
            usage["cachedContentTokenCount"] = json!(read);
        }
        Ok(Response::builder().header(CONTENT_TYPE,"application/json").body(Body::from(json!({
            "candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"text":"OK"}]}}],
            "usageMetadata":usage
        }).to_string())).unwrap())
    }
}

fn filter_view(
    terminal: cc_lb_domain::TerminalStrategy,
    filters: Vec<Arc<dyn cc_lb_routing::FilterPlugin>>,
) -> Arc<cc_lb_control::api_keys::principal_view::PrincipalView> {
    use cc_lb_control::api_keys::principal_view::{
        DialectCache, PrincipalView, RouterPipelineCache,
    };
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: filters,
        ..RouterPipelineCache::empty(terminal)
    });
    Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            "principal-test".to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]),
    ))
}

fn policy_proxy(
    clock: Arc<TestClock>,
    principal: Arc<cc_lb_control::api_keys::principal_view::PrincipalView>,
    sink: Arc<GeminiSink>,
    dispatch: Arc<dyn UpstreamDispatch>,
) -> Lifecycle {
    let authn = TestAuthn::with_principal_view(TestState::default(), principal.clone());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal)
        .upstream_records(vec![
            gemini_upstream_record(Uuid::from_u128(1), "a", true),
            gemini_upstream_record(Uuid::from_u128(2), "b", true),
            gemini_upstream_record(Uuid::from_u128(3), "c", true),
        ])
        .prompt_cache_observation_sink(sink)
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        dispatch,
        LifecycleConfig::default(),
        clock,
    )
}

struct Restriction {
    excluded: Uuid,
    until_ms: u64,
    calls: Mutex<Vec<u64>>,
}

impl cc_lb_routing::FilterPlugin for Restriction {
    fn plugin_id(&self) -> Uuid {
        Uuid::from_u128(987)
    }
    fn plugin_name(&self) -> &str {
        "restriction"
    }
    fn filter(
        &self,
        ctx: &cc_lb_routing::RoutingContext,
        _: &cc_lb_domain::Principal,
        candidates: &[cc_lb_domain::UpstreamCandidate],
    ) -> Result<cc_lb_routing::FilterOutput, cc_lb_routing::FilterError> {
        self.calls.lock().unwrap().push(ctx.now_unix_millis);
        Ok(cc_lb_routing::FilterOutput {
            kept_upstream_ids: candidates
                .iter()
                .map(|u| u.upstream_id)
                .filter(|id| *id != self.excluded || ctx.now_unix_millis >= self.until_ms)
                .collect(),
            reason: "test restriction".into(),
            per_candidate_reasons: vec![],
            subscription_preference: None,
        })
    }
}

#[tokio::test]
async fn gemini_paired_policy_replay() {
    use cc_lb_domain::TerminalStrategy::{FirstPick, Random};
    for (terminal, session) in [(Random, false), (FirstPick, false), (Random, true)] {
        let mut arms = Vec::new();
        for enabled in [true, false] {
            let principal = if enabled {
                sub_pref_view_with_terminal(terminal.clone())
            } else {
                filter_view(terminal.clone(), vec![])
            };
            let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
            let dispatch = Arc::new(ProjectReplay::default());
            let sink = Arc::new(GeminiSink::default());
            let mut proxy = policy_proxy(clock.clone(), principal, sink.clone(), dispatch.clone());
            for root in 0..2 {
                let mut contents = vec![
                    json!({"role":"user","parts":[{"text":format!("{root} {}", " oak".repeat(8800))}]}),
                ];
                for turn in 0..8 {
                    let seed: [u8; 32] = Sha256::digest(format!("0/{root}/{turn}")).into();
                    proxy = proxy.with_terminal_rng_seed(seed);
                    let mut req = provider_request(
                        cc_lb_domain::Provider::Gemini,
                        PATH,
                        json!({"contents":contents}),
                    );
                    if session {
                        req.headers_mut()
                            .insert("x-session-id", format!("session-{root}").parse().unwrap());
                    }
                    let (status, _, body) =
                        collect_body(handle_authenticated(&proxy, req).await.unwrap()).await;
                    assert_eq!(status, StatusCode::OK);
                    let reply: Value = serde_json::from_slice(&body).unwrap();
                    contents.push(reply["candidates"][0]["content"].clone());
                    contents.push(json!({"role":"user","parts":[{"text":" ice".repeat(1000)}]}));
                    clock.advance_secs(15);
                }
            }
            assert_eq!(sink.hints.lock().unwrap().len(), 16);
            arms.push(std::mem::take(&mut *dispatch.calls.lock().unwrap()));
        }
        for (i, (_, _, read)) in arms[0].iter().enumerate() {
            assert_eq!(*read > 0, i % 8 != 0);
        }
        if session || terminal == FirstPick {
            assert_eq!(arms[0], arms[1]);
        } else {
            let cost = |arm: &[(String, usize, usize)]| {
                arm.iter()
                    .map(|(_, prompt, read)| prompt * 100 - read * 95)
                    .sum::<usize>()
            };
            assert!(cost(&arms[0]) < cost(&arms[1]));
            assert!(
                arms[1]
                    .iter()
                    .enumerate()
                    .any(|(i, (_, _, read))| i % 8 != 0 && *read == 0)
            );
        }
    }
}

#[tokio::test]
async fn only_final_survivors_can_win_and_custom_only_chains_keep_their_order() {
    use cc_lb_domain::TerminalStrategy::FirstPick;
    use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
    use cc_lb_routing::FilterPlugin;
    for order in ["before", "after", "alone"] {
        let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
        let sink = Arc::new(GeminiSink::default());
        let reply = |n| {
            ResponseSpec::Json(
                json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":n,"cachedContentTokenCount":6000}}),
            )
        };
        let dispatch =
            RecordingDispatch::with_responses(vec![reply(9000), reply(16000), reply(16000)]);
        let prime = policy_proxy(
            clock.clone(),
            filter_view(FirstPick, vec![]),
            sink.clone(),
            dispatch.clone(),
        );
        let mut body = json!({"contents":[{"role":"user","parts":[{"text":" ice".repeat(9000)}]}]});
        for n in [1, 2] {
            prime
                .upstream_availability()
                .record_rate_limit(Uuid::from_u128(n), Duration::from_secs(1));
        }
        generate_at(&prime, PATH, &body).await;
        clock.advance_secs(2);
        body["contents"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","parts":[{"text":" sky".repeat(7000)}]}));
        generate_at(&prime, PATH, &body).await;
        let builtin: Arc<dyn FilterPlugin> =
            Arc::new(SubscriptionPreferenceFilter::with_clock(clock.clone()));
        let restriction: Arc<dyn FilterPlugin> = Arc::new(Restriction {
            excluded: Uuid::from_u128(1),
            until_ms: u64::MAX,
            calls: Mutex::default(),
        });
        let filters = match order {
            "before" => vec![builtin, restriction],
            "after" => vec![restriction, builtin],
            _ => vec![restriction],
        };
        let proxy = policy_proxy(
            clock,
            filter_view(FirstPick, filters),
            sink,
            dispatch.clone(),
        );
        generate_at(&proxy, PATH, &body).await;
        let expected = if order == "alone" { "b" } else { "c" };
        assert_eq!(
            dispatch.urls.lock().unwrap()[2],
            format!("http://{expected}.local{PATH}"),
            "{order}"
        );
    }
}

#[tokio::test]
async fn gemini_quota_fallback_prefers_a_warm_key_until_oauth_recovers() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let sink = Arc::new(GeminiSink::default());
    let reply = ResponseSpec::Json(
        json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":9000,"cachedContentTokenCount":6900}}),
    );
    let dispatch = RecordingDispatch::with_responses(vec![reply; 3]);
    let principal = sub_pref_principal_view();
    let authn = TestAuthn::with_principal_view(TestState::default(), principal.clone());
    let quota = Arc::new(QaSubscriptionQuotaCache::default());
    let mut oauth = gemini_upstream_record(Uuid::from_u128(3), "sub", true);
    oauth.kind = UpstreamKind::GeminiOauth;
    let set_quota = |utilization, status| {
        quota.snapshots.lock().unwrap().insert(
            Uuid::from_u128(3),
            ["gemini_5h", "gemini_7d"]
                .map(|window| {
                    QaSubscriptionQuotaCache::snapshot_with_utilization(
                        window,
                        utilization,
                        status,
                        7200,
                    )
                })
                .to_vec(),
        );
    };
    set_quota(1.0, "rejected");
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal)
        .upstream_records(vec![
            gemini_upstream_record(Uuid::from_u128(1), "cold", true),
            gemini_upstream_record(Uuid::from_u128(2), "warm", true),
            oauth,
        ])
        .subscription_quota_cache(quota.clone())
        .prompt_cache_observation_sink(sink)
        .build();
    let proxy = Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        dispatch.clone(),
        LifecycleConfig::default(),
        clock.clone(),
    );
    proxy
        .upstream_availability()
        .record_rate_limit(Uuid::from_u128(1), Duration::from_secs(1));
    let path = "/v1beta/models/gemini-2.5-pro:generateContent";
    let body = json!({"contents":[{"role":"user","parts":[{"text":" oak".repeat(9000)}]}]});
    generate_at(&proxy, path, &body).await;
    clock.advance_secs(2);
    generate_at(&proxy, path, &body).await;
    set_quota(0.1, "allowed");
    generate_at(&proxy, path, &body).await;
    assert_eq!(
        *dispatch.urls.lock().unwrap(),
        [
            format!("http://warm.local{path}"),
            format!("http://warm.local{path}"),
            format!("http://sub.local{path}")
        ]
    );
}

#[tokio::test]
async fn retry_rechecks_the_host_clock_after_a_deadline() {
    struct AdvancingDispatch(Arc<TestClock>, Arc<RecordingDispatch>);
    #[async_trait]
    impl UpstreamDispatch for AdvancingDispatch {
        async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
            self.0.advance(Duration::from_millis(1));
            self.1.dispatch(request).await
        }
    }
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let recording = RecordingDispatch::with_responses(vec![
        ResponseSpec::StatusWithHeaders(
            StatusCode::TOO_MANY_REQUESTS,
            vec![("retry-after", "2")],
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}),
        ),
        ResponseSpec::Json(json!({"candidates":[{"finishReason":"STOP"}]})),
    ]);
    let deadline = TEST_NOW_UNIX_SECS * 1000 + 1;
    let filter = Arc::new(Restriction {
        excluded: Uuid::from_u128(2),
        until_ms: deadline,
        calls: Mutex::default(),
    });
    let principal = filter_view(
        cc_lb_domain::TerminalStrategy::FirstPick,
        vec![filter.clone()],
    );
    let proxy = policy_proxy(
        clock.clone(),
        principal,
        Arc::default(),
        Arc::new(AdvancingDispatch(clock, recording.clone())),
    );
    generate_at(
        &proxy,
        PATH,
        &json!({"contents":[{"parts":[{"text":"go"}]}]}),
    )
    .await;
    assert_eq!(*filter.calls.lock().unwrap(), [deadline - 1, deadline]);
    assert_eq!(
        *recording.urls.lock().unwrap(),
        [
            format!("http://a.local{PATH}"),
            format!("http://b.local{PATH}")
        ]
    );
}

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

fn gemini_replica(
    clock: Arc<TestClock>,
    sink: Arc<GeminiSink>,
    dispatch: Arc<RecordingDispatch>,
    terminal: cc_lb_domain::TerminalStrategy,
) -> Lifecycle {
    let principal = sub_pref_view_with_terminal(terminal);
    let authn = TestAuthn::with_principal_view(TestState::default(), principal.clone());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal)
        .upstream_records(vec![
            gemini_upstream_record(Uuid::from_u128(1), "a", true),
            gemini_upstream_record(Uuid::from_u128(2), "c", true),
            gemini_upstream_record(Uuid::from_u128(3), "b", true),
        ])
        .prompt_cache_observation_sink(sink)
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        dispatch,
        LifecycleConfig::default(),
        clock,
    )
}

async fn generate_at(proxy: &Lifecycle, path: &str, body: &Value) {
    let request = provider_request(cc_lb_domain::Provider::Gemini, path, body.clone());
    let (status, _, bytes) =
        collect_body(handle_authenticated(proxy, request).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{bytes:?}");
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["candidates"][0]["finishReason"], "STOP");
}

#[tokio::test]
async fn gemini_recovery_compares_expected_reuse_across_unequal_prefixes() {
    for (old, new, expected) in [(30_000, 50_000, "b"), (48_000, 50_000, "a")] {
        let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
        let reply = |usage: Value| {
            ResponseSpec::Json(
                json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":usage}),
            )
        };
        let dispatch = RecordingDispatch::with_responses(vec![
            reply(json!({"promptTokenCount":old,"cachedContentTokenCount":old-2050})),
            reply(json!({"promptTokenCount":new})),
            reply(
                json!({"promptTokenCount":new+3000,"cachedContentTokenCount":if expected=="b" {new} else {old}}),
            ),
        ]);
        let proxy = gemini_replica(
            clock.clone(),
            Arc::default(),
            dispatch.clone(),
            cc_lb_domain::TerminalStrategy::FirstPick,
        );
        let path = "/v1beta/models/gemini-3.8-flash:generateContent";
        let mut body =
            json!({"contents":[{"role":"user","parts":[{"text":" abc".repeat(old as usize)}]}]});
        generate_at(&proxy, path, &body).await;
        for id in [1, 2] {
            proxy
                .upstream_availability()
                .record_rate_limit(Uuid::from_u128(id), Duration::from_secs(1));
        }
        body["contents"].as_array_mut().unwrap().extend([
            json!({"role":"model","parts":[{"text":"OK"}]}),
            json!({"role":"user","parts":[{"text":" xyz".repeat((new-old) as usize)}]}),
        ]);
        generate_at(&proxy, path, &body).await;
        clock.advance_secs(2);
        body["contents"].as_array_mut().unwrap().extend([
            json!({"role":"model","parts":[{"text":"OK"}]}),
            json!({"role":"user","parts":[{"text":" continue".repeat(3000)}]}),
        ]);
        generate_at(&proxy, path, &body).await;
        assert_eq!(
            *dispatch.urls.lock().unwrap(),
            [
                format!("http://a.local{path}"),
                format!("http://b.local{path}"),
                format!("http://{expected}.local{path}")
            ]
        );
    }
}

#[tokio::test]
async fn gemini_selected_completion_trains_only_its_own_evidence_class() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let sink = Arc::new(GeminiSink::default());
    let reply = |usage: Value| {
        ResponseSpec::Json(json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":usage}))
    };
    let dispatch = RecordingDispatch::with_responses(vec![
        reply(json!({"promptTokenCount":10000})),
        reply(json!({"promptTokenCount":10000})),
        reply(json!({"promptTokenCount":10000,"cachedContentTokenCount":0})),
        reply(json!({"promptTokenCount":10000,"cachedContentTokenCount":7950})),
    ]);
    let proxy = gemini_replica(
        clock.clone(),
        sink.clone(),
        dispatch,
        cc_lb_domain::TerminalStrategy::FirstPick,
    );
    let body = json!({"contents":[{"role":"user","parts":[{"text":" hello".repeat(10000)}]}]});
    let path = "/v1beta/models/gemini-3.8-flash:generateContent";
    generate_at(&proxy, path, &body).await;
    let first = sink.hints.lock().unwrap()[0].clone();
    let fraction = |hint: &GeminiCacheHint| sink.index.expected_fraction(hint, hint.observed_at_ms);
    let before = fraction(&first);
    clock.advance_secs(1);
    generate_at(&proxy, path, &body).await;
    assert_eq!(fraction(&first), before);
    clock.advance_secs(1);
    generate_at(&proxy, path, &body).await;
    let miss = sink.hints.lock().unwrap()[2].clone();
    assert_eq!(miss.read_tokens, Some(0));
    assert!(fraction(&first) < before);
    let miss_prior = fraction(&miss);
    clock.advance_secs(1);
    generate_at(&proxy, path, &body).await;
    assert!(fraction(&miss) > miss_prior);
}

#[tokio::test]
async fn gemini_aged_hit_learns_no_discount_only_from_reconciled_native_totals() {
    for (total, expect_less) in [(None, false), (Some(10000), false), (Some(10003), true)] {
        let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
        let sink = Arc::new(GeminiSink::default());
        let mut final_usage =
            json!({"promptTokenCount":10000,"candidatesTokenCount":2,"thoughtsTokenCount":1});
        if let Some(total) = total {
            final_usage["totalTokenCount"] = json!(total);
        }
        let dispatch = RecordingDispatch::with_responses(vec![
            ResponseSpec::Json(
                json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10000,"cachedContentTokenCount":7950}}),
            ),
            ResponseSpec::Json(
                json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":final_usage}),
            ),
        ]);
        let proxy = gemini_replica(
            clock.clone(),
            sink.clone(),
            dispatch,
            cc_lb_domain::TerminalStrategy::FirstPick,
        );
        let body = json!({"contents":[{"role":"user","parts":[{"text":" hello".repeat(10000)}]}]});
        generate_at(&proxy, PATH, &body).await;
        let hint = sink.hints.lock().unwrap()[0].clone();
        let retention = || sink.index.estimate(&hint, hint.observed_at_ms + 600_000).1;
        let before = retention();
        clock.advance_secs(600);
        generate_at(&proxy, PATH, &body).await;
        if expect_less {
            assert!(retention() < before);
        } else {
            assert_eq!(retention(), before, "total {total:?}");
        }
        assert_eq!(sink.hints.lock().unwrap()[1].read_tokens, None);
    }
}

#[tokio::test]
async fn gemini_split_stream_trains_only_final_destination_after_429() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let sink = Arc::new(GeminiSink::default());
    let source = Arc::new(GeminiSink::default());
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10000,"cachedContentTokenCount":7950}})),
        ResponseSpec::Json(json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10000}})),
        ResponseSpec::StatusWithHeaders(StatusCode::TOO_MANY_REQUESTS,vec![("retry-after","2")],json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}})),
        ResponseSpec::SseChunks(vec![
            Bytes::from_static(b"data: {\"usageMetadata\":{\"promptTokenCount\":10000,\"cachedContentTokenCount\":7950}}\n\n"),
            Bytes::from_static(b"data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
        ]),
    ]);
    let replica = |s| {
        gemini_replica(
            clock.clone(),
            s,
            dispatch.clone(),
            cc_lb_domain::TerminalStrategy::FirstPick,
        )
    };
    let a = replica(sink.clone());
    let b = replica(source.clone());
    for id in [1, 2] {
        b.upstream_availability()
            .record_rate_limit(Uuid::from_u128(id), Duration::from_secs(1));
    }
    let body = json!({"contents":[{"role":"user","parts":[{"text":" review".repeat(10000)}]}]});
    generate_at(&a, PATH, &body).await;
    generate_at(&b, PATH, &body).await;
    let first = sink.hints.lock().unwrap()[0].clone();
    let second = source.hints.lock().unwrap()[0].clone();
    assert_ne!(first.scope, second.scope);
    let now = first.observed_at_ms;
    sink.index.insert(second.clone(), now);
    let before = sink.index.expected_fraction(&first, now);
    clock.advance_secs(1);
    let path = "/v1beta/models/gemini-helium:streamGenerateContent?alt=sse";
    let request = provider_request(cc_lb_domain::Provider::Gemini, path, body);
    let (status, _, bytes) = collect_body(handle_authenticated(&a, request).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{bytes:?}");
    assert_eq!(dispatch.call_count(), 4);
    assert_eq!(
        sink.hints.lock().unwrap().last().unwrap().upstream_id,
        second.upstream_id
    );
    assert_eq!(sink.index.expected_fraction(&first, now), before);
    assert_eq!(sink.index.expected_fraction(&second, now), 2. / 3.);
}

#[tokio::test]
async fn first_pick_retries_on_warm_peer_and_stays_there_for_48_turns() {
    for model in [
        "gemini-3.5-flash-lite",
        "gemini-3.8-flash",
        "gemini-4-argon",
    ] {
        let path = format!("/v1beta/models/{model}:generateContent");
        let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
        let sinks = [
            Arc::new(GeminiSink::default()),
            Arc::new(GeminiSink::default()),
        ];
        let answer = json!({"role":"model","parts":[{"text":"Ready"}]});
        let hit = |turn: usize| {
            ResponseSpec::Json(json!({
                "candidates":[{"content":answer,"finishReason":"STOP"}],
                "usageMetadata":{"promptTokenCount":10_000 + turn * 100,
                                 "cachedContentTokenCount":7_500 + turn * 100}
            }))
        };
        let mut replies = vec![
            hit(1),
            hit(1),
            ResponseSpec::StatusWithHeaders(
                StatusCode::TOO_MANY_REQUESTS,
                vec![("retry-after", "2")],
                json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}),
            ),
        ];
        replies.extend((2..=48).map(hit));
        let dispatch = RecordingDispatch::with_responses(replies);
        let replicas = sinks.each_ref().map(|sink| {
            gemini_replica(
                clock.clone(),
                sink.clone(),
                dispatch.clone(),
                cc_lb_domain::TerminalStrategy::FirstPick,
            )
        });
        let mut body = json!({"contents":[{"role":"user","parts":[{"text":"Review this module.\n".repeat(2000)}]}]});
        // Independent successful requests establish the same prefix on A and B.
        for id in [1, 2] {
            replicas[1]
                .upstream_availability()
                .record_rate_limit(Uuid::from_u128(id), Duration::from_secs(1));
        }
        let a = format!("http://a.local{path}");
        let b = format!("http://b.local{path}");
        for (replica, url) in replicas.iter().zip([&a, &b]) {
            generate_at(replica, &path, &body).await;
            assert_eq!(dispatch.urls.lock().unwrap().last(), Some(url));
        }
        let peer_hit = sinks[1].hints.lock().unwrap()[0].clone();
        sinks[0].index.insert(peer_hit, TEST_NOW_UNIX_SECS * 1000);

        for turn in 2..=48 {
            clock.advance_secs(1);
            body["contents"].as_array_mut().unwrap().extend([
                answer.clone(),
                json!({"role":"user","parts":[{"text":format!("Review section {turn}")}]}),
            ]);
            let current = turn % 2;
            generate_at(&replicas[current], &path, &body).await;
            if turn == 2 {
                assert_eq!(dispatch.urls.lock().unwrap()[2..], [a.clone(), b.clone()]);
                assert_eq!(dispatch.captured_body(2), dispatch.captured_body(3));
            }
            assert_eq!(
                dispatch.urls.lock().unwrap().last(),
                Some(&b),
                "{model} turn {turn}"
            );
            // Deliver only the final upstream's new observation to the other replica.
            let hint = sinks[current].hints.lock().unwrap().last().unwrap().clone();
            assert_eq!(hint.upstream_id, Uuid::from_u128(3));
            let now = hint.observed_at_ms;
            sinks[1 - current].index.insert(hint, now);
        }
        assert_eq!(dispatch.call_count(), 50);
    }
}

#[tokio::test]
async fn first_pick_prefers_a_recent_complete_input_after_recovery_but_not_a_template() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(json!({
            "candidates":[{"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":10_000}
        }));
        3
    ]);
    let proxy = gemini_replica(
        clock.clone(),
        Arc::default(),
        dispatch.clone(),
        cc_lb_domain::TerminalStrategy::FirstPick,
    );
    for id in [1, 2] {
        proxy
            .upstream_availability()
            .record_rate_limit(Uuid::from_u128(id), Duration::from_secs(1));
    }
    let path = "/v1beta/models/gemini-3.8-flash:generateContent";
    let mut body = json!({
        "systemInstruction":{"parts":[{"text":"Follow these rules.\n".repeat(2000)}]},
        "contents":[{"role":"user","parts":[{"text":"Inspect this file"}]}]
    });
    generate_at(&proxy, path, &body).await;
    clock.advance_secs(2);
    body["contents"].as_array_mut().unwrap().extend([
        json!({"role":"model","parts":[{"text":"Ready"}]}),
        json!({"role":"user","parts":[{"text":"Review it"}]}),
    ]);
    generate_at(&proxy, path, &body).await;
    body["contents"][0]["parts"][0]["text"] = json!("Unrelated request");
    generate_at(&proxy, path, &body).await;
    let b = format!("http://b.local{path}");
    assert_eq!(
        *dispatch.urls.lock().unwrap(),
        [b.clone(), b, format!("http://a.local{path}")]
    );
}

#[tokio::test]
async fn random_breaks_equal_positive_ties_only_among_warm_finalists() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(json!({
            "candidates":[{"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":10_000,"cachedContentTokenCount":7_500}
        }));
        4
    ]);
    let sink = Arc::new(GeminiSink::default());
    let proxy = gemini_replica(
        clock.clone(),
        sink.clone(),
        dispatch.clone(),
        cc_lb_domain::TerminalStrategy::Random,
    );
    let path = "/v1beta/models/gemini-3.8-flash:generateContent";
    let body =
        json!({"contents":[{"role":"user","parts":[{"text":"Inspect this.\n".repeat(3000)}]}]});
    // Warm A and B independently, then restore the cold middle candidate C.
    let availability = proxy.upstream_availability();
    availability.record_rate_limit(Uuid::from_u128(2), Duration::from_secs(4));
    availability.record_rate_limit(Uuid::from_u128(3), Duration::from_secs(1));
    generate_at(&proxy, path, &body).await;
    clock.advance_secs(2);
    availability.record_rate_limit(Uuid::from_u128(1), Duration::from_secs(1));
    generate_at(&proxy, path, &body).await;
    clock.advance_secs(3);

    // Use two independent recipients so the first choice cannot train the
    // second one. Deliver equally fresh evidence for both projects.
    let now = (TEST_NOW_UNIX_SECS + 5) * 1000;
    let pick_second = (0..=u8::MAX)
        .map(|byte| [byte; 32])
        .find(|seed| {
            StdRng::from_seed(*seed).random_range(0..2usize) == 1
                && StdRng::from_seed(*seed).random_range(0..3usize) == 1
        })
        .unwrap();
    for seed in [seed_for_index(0), pick_second] {
        let peer = Arc::new(GeminiSink::default());
        for mut hint in sink.hints.lock().unwrap().iter().cloned() {
            hint.observed_at_ms = now;
            peer.index.insert(hint, now);
        }
        let replica = gemini_replica(
            clock.clone(),
            peer,
            dispatch.clone(),
            cc_lb_domain::TerminalStrategy::Random,
        )
        .with_terminal_rng_seed(seed);
        generate_at(&replica, path, &body).await;
    }
    let a = format!("http://a.local{path}");
    let b = format!("http://b.local{path}");
    assert_eq!(*dispatch.urls.lock().unwrap(), [a.clone(), b.clone(), a, b]);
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

#[tokio::test]
async fn another_models_429_does_not_move_a_warm_conversation() {
    const OTHER: &str = "/v1beta/models/gemini-4-neon:generateContent";
    let ok = |prompt: u64, read: u64| {
        ResponseSpec::Json(json!({
            "candidates":[{"content":{"role":"model","parts":[{"text":"OK"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":prompt,"candidatesTokenCount":1,
                "totalTokenCount":prompt + 1,"cachedContentTokenCount":read}
        }))
    };
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let recording = RecordingDispatch::with_responses(vec![
        ok(9_000, 0),
        ok(9_000, 9_000),
        ResponseSpec::StatusWithHeaders(
            StatusCode::TOO_MANY_REQUESTS,
            vec![],
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}),
        ),
        ok(10, 0),
        ok(10_000, 9_000),
        ok(10, 0),
        ok(10, 0),
    ]);
    let proxy = policy_proxy(
        clock.clone(),
        sub_pref_view_with_terminal(cc_lb_domain::TerminalStrategy::FirstPick),
        Arc::new(GeminiSink::default()),
        recording.clone(),
    );
    let other = json!({"contents":[{"role":"user","parts":[{"text":"go"}]}]});
    let mut contents = vec![json!({"role":"user","parts":[{"text":" oak".repeat(9_000)}]})];
    for _ in 0..2 {
        generate_at(&proxy, PATH, &json!({"contents":contents})).await;
        clock.advance_secs(5);
    }
    generate_at(&proxy, OTHER, &other).await;
    clock.advance_secs(5);
    contents.push(json!({"role":"model","parts":[{"text":"OK"}]}));
    contents.push(json!({"role":"user","parts":[{"text":" ice".repeat(1_000)}]}));
    generate_at(&proxy, PATH, &json!({"contents":contents})).await;
    // The rejected model keeps its own cooldown, which the other model's success did not clear.
    clock.advance_secs(54);
    generate_at(&proxy, OTHER, &other).await;
    clock.advance_secs(1);
    generate_at(&proxy, OTHER, &other).await;
    let url = |host: &str, path: &str| format!("http://{host}.local{path}");
    assert_eq!(
        *recording.urls.lock().unwrap(),
        [
            url("a", PATH),
            url("a", PATH),
            url("a", OTHER),
            url("b", OTHER),
            url("a", PATH),
            url("b", OTHER),
            url("a", OTHER),
        ]
    );
}

#[tokio::test]
async fn retry_prefers_the_shortest_cooldown_over_a_warm_cooling_peer() {
    let limited = |secs: &'static str| {
        ResponseSpec::StatusWithHeaders(
            StatusCode::TOO_MANY_REQUESTS,
            vec![("retry-after", secs)],
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED"}}),
        )
    };
    let ok = || {
        ResponseSpec::Json(json!({
            "candidates":[{"content":{"role":"model","parts":[{"text":"OK"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":9_000,"candidatesTokenCount":1,
                "totalTokenCount":9_001,"cachedContentTokenCount":9_000}
        }))
    };
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let recording = RecordingDispatch::with_responses(vec![
        // C serves the conversation and becomes warm.
        limited("1"),
        limited("1"),
        ok(),
        // An unrelated request leaves A ready soon, B later, and C much later.
        limited("1"),
        limited("10"),
        limited("290"),
        // The conversation tries A, then must not wait on C.
        limited("1"),
        ok(),
    ]);
    let proxy = policy_proxy(
        clock.clone(),
        sub_pref_view_with_terminal(cc_lb_domain::TerminalStrategy::FirstPick),
        Arc::new(GeminiSink::default()),
        recording.clone(),
    );
    let conversation =
        json!({"contents":[{"role":"user","parts":[{"text":" oak".repeat(9_000)}]}]});
    let unrelated = json!({"contents":[{"role":"user","parts":[{"text":"go"}]}]});
    for body in [&conversation, &unrelated, &conversation] {
        let request = provider_request(cc_lb_domain::Provider::Gemini, PATH, body.clone());
        collect_body(handle_authenticated(&proxy, request).await.unwrap()).await;
        clock.advance_secs(2);
    }
    assert!(proxy.upstream_availability().is_fast_all_healthy());
    let hosts: Vec<_> = recording
        .urls
        .lock()
        .unwrap()
        .iter()
        .map(|url| url.trim_start_matches("http://")[..1].to_owned())
        .collect();
    assert_eq!(hosts, ["a", "b", "c", "a", "b", "c", "a", "b"]);
}
