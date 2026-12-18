use std::time::Duration;

use http::{Request, Response};
use tower_http::trace::{
    HttpMakeClassifier, MakeSpan, OnBodyChunk, OnRequest, OnResponse, TraceLayer,
};
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

pub type ObservabilityTraceLayer = TraceLayer<
    HttpMakeClassifier,
    ProxyMakeSpan,
    ProxyOnRequest,
    ProxyOnResponse,
    ProxyOnBodyChunk,
>;

pub fn trace_layer() -> ObservabilityTraceLayer {
    TraceLayer::new_for_http()
        .make_span_with(ProxyMakeSpan::default())
        .on_request(ProxyOnRequest)
        .on_response(ProxyOnResponse)
        .on_body_chunk(ProxyOnBodyChunk)
}

pub type RouteTemplateFn = fn(&str) -> Option<&'static str>;
pub type ScopeLabelFn = fn(&http::Extensions) -> Option<&'static str>;

#[derive(Clone, Copy, Debug, Default)]
pub struct ProxyMakeSpan {
    route_template: Option<RouteTemplateFn>,
    scope_label: Option<ScopeLabelFn>,
}

impl ProxyMakeSpan {
    pub fn with_route_template(route_template: RouteTemplateFn) -> Self {
        Self {
            route_template: Some(route_template),
            scope_label: None,
        }
    }

    pub fn with_route_and_scope_template(
        route_template: RouteTemplateFn,
        scope_label: ScopeLabelFn,
    ) -> Self {
        Self {
            route_template: Some(route_template),
            scope_label: Some(scope_label),
        }
    }
}

impl<B> MakeSpan<B> for ProxyMakeSpan {
    fn make_span(&mut self, request: &Request<B>) -> Span {
        let span = tracing::info_span!(
            "proxy.request",
            otel.name = tracing::field::Empty,
            otel.kind = "server",
            http.request.method = %request.method(),
            http.route = tracing::field::Empty,
            cc_lb.provider_scope = tracing::field::Empty,
            url.path = request.uri().path(),
            http.response.status_code = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
            cc_lb.request.id = tracing::field::Empty,
        );
        if let Some(scope) = self
            .scope_label
            .and_then(|extractor| extractor(request.extensions()))
        {
            span.record("cc_lb.provider_scope", scope);
        }
        match self
            .route_template
            .and_then(|template| template(request.uri().path()))
        {
            Some(route) => {
                span.record("http.route", route);
                span.record(
                    "otel.name",
                    format!("{} {route}", request.method()).as_str(),
                );
            }
            None => {
                span.record("otel.name", request.method().as_str());
            }
        }
        if let Some(parent) = crate::parent_context_from_headers(request.headers()) {
            let _ = span.set_parent(parent);
        }
        span
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProxyOnRequest;

impl<B> OnRequest<B> for ProxyOnRequest {
    fn on_request(&mut self, request: &Request<B>, span: &Span) {
        let request_id = header_value(request, "request-id")
            .or_else(|| header_value(request, "x-request-id"))
            .unwrap_or("");
        if !request_id.is_empty() {
            span.record("cc_lb.request.id", request_id);
        }

        if tracing::enabled!(target: "cc_lb_observability::http", tracing::Level::DEBUG) {
            let user_agent = header_value(request, "user-agent").unwrap_or("");
            tracing::debug!(
                target: "cc_lb_observability::http",
                method = %request.method(),
                path = request.uri().path(),
                query_present = request.uri().query().is_some(),
                request_id,
                downstream_user_agent = user_agent,
                "request_started"
            );
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProxyOnResponse;

impl<B> OnResponse<B> for ProxyOnResponse {
    fn on_response(self, response: &Response<B>, latency: Duration, span: &Span) {
        let status = response.status();
        span.record("http.response.status_code", i64::from(status.as_u16()));
        if status.is_server_error() {
            span.record("otel.status_code", "ERROR");
        }
        let duration_seconds = latency.as_secs_f64();
        let status_label = status.as_u16().to_string();

        // Observe proxy response headers, including local responses inside this layer
        // (404/405 fallbacks, authentication failures, pre-routing errors). This hook
        // cannot see principal, upstream, or model, so these header-time metrics carry
        // no attribution labels; attributed terminal counts are owned by the lifecycle
        // event logger (`cc_lb_requests_completed_total`). Drain rejections bypass this
        // hook before authentication. This is not terminal completion of a response.
        metrics::counter!(
            "cc_lb_requests_started_total",
            "status" => status_label
        )
        .increment(1);
        metrics::histogram!("cc_lb_request_headers_duration_seconds").record(duration_seconds);

        tracing::debug!(
            target: "cc_lb_observability::http",
            status = status.as_u16(),
            latency_ms = latency.as_millis(),
            "response_headers_started"
        );
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProxyOnBodyChunk;

impl<B> OnBodyChunk<B> for ProxyOnBodyChunk
where
    B: AsRef<[u8]>,
{
    fn on_body_chunk(&mut self, chunk: &B, latency: Duration, _span: &Span) {
        let chunk_bytes = chunk.as_ref().len();

        // Transport body chunks are not SSE events and are intentionally observed
        // without creating per-chunk child spans or parsing the chunk contents.
        // Provider attribution is unavailable to this hook, so the counter is label-free.
        metrics::counter!("cc_lb_response_body_chunks_total").increment(1);

        tracing::debug!(
            target: "cc_lb_observability::http",
            chunk_bytes,
            latency_ms = latency.as_millis(),
            "response_transport_body_chunk"
        );
    }
}

fn header_value<'a, B>(request: &'a Request<B>, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

#[cfg(test)]
mod tests {
    use opentelemetry::Value;
    use opentelemetry::trace::{Status, TracerProvider as _};
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing_subscriber::prelude::*;

    use super::*;

    #[test]
    fn proxy_http_status_is_exported_as_an_integer() {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("proxy-status")));
        tracing::subscriber::with_default(subscriber, || {
            for status in [http::StatusCode::OK, http::StatusCode::BAD_GATEWAY] {
                let request = Request::builder()
                    .uri("/v1/messages")
                    .body(())
                    .expect("proxy request");
                let span = ProxyMakeSpan::default().make_span(&request);
                let response = Response::builder()
                    .status(status)
                    .body(())
                    .expect("proxy response");
                span.in_scope(|| {
                    ProxyOnResponse.on_response(&response, Duration::from_micros(125), &span);
                });
            }
        });
        provider.force_flush().expect("flush proxy spans");
        let spans = exporter.get_finished_spans().expect("exported proxy spans");
        assert_eq!(spans.len(), 2);
        for (span, expected_status) in spans.into_iter().zip([200, 502]) {
            let status = span
                .attributes
                .iter()
                .find(|attribute| attribute.key.as_str() == "http.response.status_code")
                .map(|attribute| &attribute.value);
            assert_eq!(status, Some(&Value::I64(expected_status)));
            assert_eq!(
                matches!(span.status, Status::Error { .. }),
                expected_status == 502,
            );
        }
        provider.shutdown().expect("shutdown proxy provider");
    }

    #[test]
    fn proxy_make_span_records_provider_scope_without_mutating_http_route() {
        #[derive(Clone, Copy)]
        struct TestScope(&'static str);

        fn route_tmpl(path: &str) -> Option<&'static str> {
            (path == "/v1/responses").then_some("/v1/responses")
        }
        fn scope_lbl(ext: &http::Extensions) -> Option<&'static str> {
            ext.get::<TestScope>().map(|s| s.0)
        }

        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("proxy-scope")));
        tracing::subscriber::with_default(subscriber, || {
            let mut request = Request::builder()
                .uri("/v1/responses")
                .body(())
                .expect("proxy request");
            request.extensions_mut().insert(TestScope("xai"));
            let span = ProxyMakeSpan::with_route_and_scope_template(route_tmpl, scope_lbl)
                .make_span(&request);
            drop(span);
        });
        provider.force_flush().expect("flush scope span");
        let spans = exporter.get_finished_spans().expect("exported scope span");
        assert_eq!(spans.len(), 1);
        let attrs = &spans[0].attributes;
        let http_route = attrs
            .iter()
            .find(|a| a.key.as_str() == "http.route")
            .map(|a| &a.value);
        let provider_scope = attrs
            .iter()
            .find(|a| a.key.as_str() == "cc_lb.provider_scope")
            .map(|a| &a.value);
        assert_eq!(http_route, Some(&Value::String("/v1/responses".into())));
        assert_eq!(provider_scope, Some(&Value::String("xai".into())));
        provider.shutdown().expect("shutdown scope provider");
    }
}
