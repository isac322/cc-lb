//! Picks the allowed Vertex location that serves a model. This cursor moves
//! within one upstream and never spends the cross-upstream failover budget.
use super::routing::{is_vertex_regional_endpoint, vertex_scope};
use super::types::CollectedResponse;
use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_control::model_support::{LocationOperation, LocationSupport, VertexListing};
use cc_lb_vertex_rewrite::{VertexRoute, ingress_path};

/// The next location to try, as an index into
/// [`DynamicView::vertex_location_records`].
///
/// A location that recently rejected the model is chosen only for the first
/// attempt, when every allowed location did, so the client gets a real answer.
/// `cooling` locations are never chosen. Google serves custom voices at
/// `global` only, so `custom_voice` prefers it.
fn choose(
    view: &DynamicView,
    records: &[UpstreamRecord],
    target: Option<(&str, LocationOperation)>,
    custom_voice: bool,
    cooling: &HashSet<(String, String)>,
    tried: &[usize],
    now_unix_secs: u64,
) -> Option<usize> {
    let available = |index: usize| {
        !tried.contains(&index)
            && (cooling.is_empty()
                || vertex_scope(&records[index]).is_none_or(|scope| !cooling.contains(&scope)))
    };
    let Some((model, operation)) = target else {
        return available(0).then_some(0);
    };
    let support = view.model_support.assess_locations(
        &records[0],
        records.iter().filter_map(location_of),
        model,
        operation,
        now_unix_secs,
    );
    // Catalogs can omit models that work. Only a refusal may move a request out
    // of a primary location whose alternatives the operator did not list.
    let automatic = view
        .upstream_by_id(records[0].id)
        .and_then(|record| record.vertex.as_ref())
        .is_some_and(|config| config.fallback_locations.is_empty());
    let refused = support[0] == LocationSupport::Rejected || tried.contains(&0);
    let best = (0..support.len())
        .filter(|&index| available(index) && (index == 0 || refused || !automatic))
        .min_by_key(|&index| {
            let rejected = support[index] == LocationSupport::Rejected;
            let mute = custom_voice && location_of(&records[index]) != Some("global");
            (rejected, mute, support[index])
        })?;
    if support[best] < LocationSupport::Rejected {
        return Some(best);
    }
    let all_rejected = support
        .iter()
        .all(|support| *support == LocationSupport::Rejected);
    (tried.is_empty() && all_rejected).then_some(best)
}

pub(super) fn location_of(record: &UpstreamRecord) -> Option<&str> {
    match &record.vertex.as_ref()?.target {
        cc_lb_domain::VertexTarget::Regional { location, .. } => Some(location),
        cc_lb_domain::VertexTarget::Express => None,
    }
}

/// Whether admission must price this record as a regional endpoint. Upstreams
/// without fallback locations keep their existing estimate.
pub(super) fn admits_regional_price(view: &DynamicView, record: &UpstreamRecord) -> bool {
    !view.vertex_location_records(record.id).is_empty() && is_vertex_regional_endpoint(record)
}

/// Builds the signer for `record`, targeting its location when the upstream
/// allows more than one.
pub(super) async fn build_signer(
    view: &DynamicView,
    record: &UpstreamRecord,
    upstream: &Upstream,
) -> Result<Arc<dyn Signer>, cc_lb_upstream::SignerError> {
    let factory = view.signer_factory.with_router_choice(record.name.clone());
    match location_of(record) {
        Some(location) if !view.vertex_location_records(record.id).is_empty() => {
            factory.build_for_vertex_location(upstream, location).await
        }
        _ => factory.build(upstream).await,
    }
}

/// Provider-owned state stays where it was created, so a request that creates
/// or references it may use only the primary location.
fn references_cached_content(body: &Value) -> bool {
    let present = |value: &Value| {
        ["cachedContent", "cached_content"]
            .iter()
            .any(|key| value.get(key).is_some_and(|name| !name.is_null()))
    };
    present(body)
        || ["generateContentRequest", "generate_content_request"]
            .iter()
            .any(|key| body.get(key).is_some_and(present))
}

/// Location choices of one HTTP request.
pub(super) struct VertexLocations<'v> {
    view: &'v DynamicView,
    /// The model and what the request does with it. `None` keeps the request
    /// on the primary location.
    target: Option<(String, LocationOperation)>,
    /// Whether the request speaks with a custom voice.
    custom_voice: bool,
    /// Project and location pairs that rate-limited this request.
    cooling: HashSet<(String, String)>,
    /// Routing scores an upstream at the location that will serve it, so one
    /// choice is kept until the cooldowns change.
    picks: Vec<(Uuid, Option<&'v UpstreamRecord>)>,
    /// Locations of the current upstream that already received the request.
    tried: Vec<usize>,
    first_rejection: Option<CollectedResponse>,
}

impl<'v> VertexLocations<'v> {
    pub(super) fn new(view: &'v DynamicView, path: &str, body: Option<&Value>) -> Self {
        let target = ingress_path(path).ok().and_then(|(route, model)| {
            let operation = match route {
                VertexRoute::Generate | VertexRoute::Stream => LocationOperation::Generate,
                VertexRoute::Count => LocationOperation::CountTokens,
                VertexRoute::ModelGet => LocationOperation::GetModel,
                VertexRoute::Live | VertexRoute::CachedCreate | VertexRoute::Models => return None,
            };
            let model = model.filter(|_| !body.is_some_and(references_cached_content))?;
            Some((model.to_owned(), operation))
        });
        Self {
            view,
            custom_voice: body.is_some_and(names_custom_voice),
            target,
            cooling: HashSet::new(),
            picks: Vec::new(),
            tried: Vec::new(),
            first_rejection: None,
        }
    }

    fn target(&self) -> Option<(&str, LocationOperation)> {
        self.target
            .as_ref()
            .map(|(model, operation)| (model.as_str(), *operation))
    }

    pub(super) fn cool_down(&mut self, record: &UpstreamRecord) {
        if let Some(scope) = vertex_scope(record) {
            self.cooling.insert(scope);
            self.picks.clear();
        }
    }

    /// Returns `record` narrowed to the location that will serve this request,
    /// or `None` when every usable location is cooling down.
    pub(super) fn effective(
        &mut self,
        record: &'v UpstreamRecord,
        now_unix_secs: u64,
    ) -> Option<&'v UpstreamRecord> {
        let records = self.view.vertex_location_records(record.id);
        if records.is_empty() {
            let cooling = !self.cooling.is_empty()
                && vertex_scope(record).is_some_and(|scope| self.cooling.contains(&scope));
            return (!cooling).then_some(record);
        }
        if let Some((_, pick)) = self.picks.iter().find(|(id, _)| *id == record.id) {
            return *pick;
        }
        let pick = choose(
            self.view,
            records,
            self.target(),
            self.custom_voice,
            &self.cooling,
            &[],
            now_unix_secs,
        )
        .map(|index| &records[index]);
        self.picks.push((record.id, pick));
        pick
    }

    /// Starts the location cursor of a newly routed upstream.
    pub(super) fn begin(&mut self, effective: &UpstreamRecord) {
        self.first_rejection = None;
        self.tried.clear();
        self.tried.extend(
            self.view
                .vertex_location_records(effective.id)
                .iter()
                .position(|record| record.vertex == effective.vertex),
        );
    }

    /// The model whose rejection would move this request to another location.
    pub(super) fn movable_model(&self) -> Option<&str> {
        if self.tried.is_empty() {
            return None;
        }
        self.target().map(|(model, _)| model)
    }

    /// Learns that `effective` does not serve the model. Returns the next
    /// location, or the first location's answer when none is left.
    pub(super) fn reject(
        &mut self,
        effective: &UpstreamRecord,
        rejection: CollectedResponse,
        now_unix_secs: u64,
    ) -> Result<&'v UpstreamRecord, CollectedResponse> {
        if let (Some(location), Some((model, operation))) = (location_of(effective), self.target())
        {
            self.view.model_support.observe_location_rejection(
                effective,
                location,
                model,
                operation,
                now_unix_secs,
            );
        }
        let first = self.first_rejection.take().unwrap_or(rejection);
        let records = self.view.vertex_location_records(effective.id);
        let Some(next) = choose(
            self.view,
            records,
            self.target(),
            self.custom_voice,
            &self.cooling,
            &self.tried,
            now_unix_secs,
        ) else {
            return Err(first);
        };
        self.first_rejection = Some(first);
        self.tried.push(next);
        Ok(&records[next])
    }

    /// Drops the location cursor when the next location cannot be routed.
    pub(super) fn take_first_rejection(&mut self) -> Option<CollectedResponse> {
        self.first_rejection.take()
    }
}

pub(super) fn is_model_rejection(body: &[u8], model: &str) -> bool {
    sonic_rs::from_slice::<Value>(body).is_ok_and(|value| {
        value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .is_some_and(|message| {
                cc_lb_vertex_rewrite::rejects_publisher_model(message.trim_start(), model)
            })
    })
}

/// Location cursor of one Live session, kept for reconnects before setup.
pub(crate) struct LiveLocations {
    view: Arc<DynamicView>,
    upstream_id: Uuid,
    model: String,
    tried: Vec<usize>,
    first_close: Option<(u16, String)>,
    pub(super) admission: LiveAdmission,
}

/// Inputs that admit the session again when its location changes the price.
pub(super) struct LiveAdmission {
    pub(super) ctx: RequestContext,
    pub(super) request: Option<LimitRequest>,
    /// How long the session's setup took to reserve its limits.
    pub(super) limit_reserve_ms: u64,
    pub(super) regional_price: bool,
    pub(super) route: cc_lb_lifecycle::RouteInfo,
}

/// What a provider close before setup means for the session's location.
pub enum LiveRejection {
    /// The close does not reject the model at this location.
    Unrelated,
    /// Another allowed location may serve the model.
    Retry,
    /// Every usable location rejected the model; this is the first answer.
    Exhausted { code: u16, reason: String },
}

/// `record` narrowed to `location`, which is empty for upstreams without one.
pub(super) fn record_at<'v>(
    view: &'v DynamicView,
    record: &'v UpstreamRecord,
    location: &str,
) -> Option<&'v UpstreamRecord> {
    let records = match view.vertex_location_records(record.id) {
        [] => std::slice::from_ref(record),
        records => records,
    };
    records
        .iter()
        .find(|record| location_of(record).unwrap_or_default() == location)
}

pub(super) fn live_location<'v>(
    view: &'v DynamicView,
    record: &'v UpstreamRecord,
    model: &str,
    setup: Option<&Value>,
    now_unix_secs: u64,
) -> (&'v UpstreamRecord, Option<usize>) {
    let records = view.vertex_location_records(record.id);
    if records.is_empty() {
        return (record, None);
    }
    if setup.is_none_or(references_cached_content) {
        return (&records[0], None);
    }
    let index = choose(
        view,
        records,
        Some((model, LocationOperation::Live)),
        setup.is_some_and(names_custom_voice),
        &HashSet::new(),
        &[],
        now_unix_secs,
    )
    .unwrap_or(0);
    (&records[index], Some(index))
}

impl LiveLocations {
    pub(super) fn new(
        view: Arc<DynamicView>,
        upstream_id: Uuid,
        model: &str,
        index: usize,
        admission: LiveAdmission,
    ) -> Self {
        Self {
            view,
            upstream_id,
            model: model.to_owned(),
            tried: vec![index],
            first_close: None,
            admission,
        }
    }

    pub(super) fn view(&self) -> &Arc<DynamicView> {
        &self.view
    }

    fn next(&self, now_unix_secs: u64) -> Option<usize> {
        choose(
            &self.view,
            self.view.vertex_location_records(self.upstream_id),
            Some((&self.model, LocationOperation::Live)),
            // The first choice already preferred `global`.
            false,
            &HashSet::new(),
            &self.tried,
            now_unix_secs,
        )
    }

    pub(crate) fn has_next(&self, now_unix_secs: u64) -> bool {
        self.next(now_unix_secs).is_some()
    }

    pub(super) fn advance(&mut self, now_unix_secs: u64) -> Option<usize> {
        let next = self.next(now_unix_secs)?;
        self.tried.push(next);
        Some(next)
    }

    pub(crate) fn observe_close(
        &mut self,
        code: u16,
        reason: &str,
        now_unix_secs: u64,
    ) -> LiveRejection {
        if code != 1008 || !cc_lb_vertex_rewrite::rejects_publisher_model(reason, &self.model) {
            return LiveRejection::Unrelated;
        }
        let records = self.view.vertex_location_records(self.upstream_id);
        if let Some(record) = self.tried.last().and_then(|&index| records.get(index))
            && let Some(location) = location_of(record)
        {
            self.view.model_support.observe_location_rejection(
                record,
                location,
                &self.model,
                LocationOperation::Live,
                now_unix_secs,
            );
        }
        let (code, reason) = self
            .first_close
            .get_or_insert_with(|| (code, reason.to_owned()))
            .clone();
        if self.has_next(now_unix_secs) {
            LiveRejection::Retry
        } else {
            LiveRejection::Exhausted { code, reason }
        }
    }
}

const PAGE_TOKEN_PREFIX: &str = "cc-lb.";
/// The largest page the Gemini Developer API returns.
const MAX_MODEL_PAGE: usize = 1000;

/// A position in the merged listing of one upstream. It is valid only for the
/// listing contents it was issued for.
#[derive(Clone, Copy)]
pub(super) struct ListingCursor {
    pub(super) upstream_id: Uuid,
    digest: [u8; 8],
    offset: u32,
}

impl ListingCursor {
    fn encode(self) -> String {
        let mut bytes = Vec::with_capacity(28);
        bytes.extend_from_slice(self.upstream_id.as_bytes());
        bytes.extend_from_slice(&self.digest);
        bytes.extend_from_slice(&self.offset.to_be_bytes());
        format!("{PAGE_TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    fn decode(token: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(token).ok()?;
        let (id, rest) = bytes.split_first_chunk::<16>()?;
        let (digest, offset) = rest.split_first_chunk::<8>()?;
        Some(Self {
            upstream_id: Uuid::from_bytes(*id),
            digest: *digest,
            offset: u32::from_be_bytes(offset.try_into().ok()?),
        })
    }
}

/// Paging parameters of a model listing request.
#[derive(Default)]
pub(super) struct ListingPage {
    /// Set when the client continues a merged listing. `Err` marks a damaged
    /// token, which no provider can resolve either.
    pub(super) cursor: Option<Result<ListingCursor, ()>>,
    /// A token some provider issued. Only that provider understands it.
    provider_token: bool,
    size: Option<String>,
}

impl ListingPage {
    /// Returns `None` unless the request lists models.
    pub(super) fn from_request(method: &Method, path: &str, query: Option<&str>) -> Option<Self> {
        if method != Method::GET || !matches!(ingress_path(path), Ok((VertexRoute::Models, _))) {
            return None;
        }
        let mut page = Self::default();
        for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match key.as_ref() {
                "pageToken" if !value.is_empty() => {
                    page.cursor = value
                        .strip_prefix(PAGE_TOKEN_PREFIX)
                        .map(|token| ListingCursor::decode(token).ok_or(()));
                    page.provider_token = page.cursor.is_none();
                }
                "pageSize" => page.size = Some(value.into_owned()),
                _ => {}
            }
        }
        Some(page)
    }

    /// Renders the merged listing. `Ok(None)` means the provider must answer.
    pub(super) fn render(
        &self,
        upstream_id: Uuid,
        listing: Option<&VertexListing>,
        allowed: impl Fn(&str) -> bool,
    ) -> Result<Option<Value>, &'static str> {
        const STALE_TOKEN: &str = "Invalid or expired page token.";
        let cursor = match self.cursor {
            Some(Ok(cursor)) if cursor.upstream_id == upstream_id => Some(cursor),
            Some(_) => return Err(STALE_TOKEN),
            None => None,
        };
        let Some(listing) = listing.filter(|_| !self.provider_token) else {
            return if cursor.is_some() {
                Err(STALE_TOKEN)
            } else {
                Ok(None)
            };
        };
        if cursor.is_some_and(|cursor| {
            cursor.digest != listing.digest || cursor.offset as usize >= listing.models.len()
        }) {
            return Err(STALE_TOKEN);
        }
        // Zero asks for the default, so a page always makes progress.
        let size = match self.size.as_deref() {
            None | Some("") => 0,
            Some(size) => size.parse::<u32>().map_err(|_| "Invalid page size.")? as usize,
        };
        let size = if size == 0 {
            MAX_MODEL_PAGE
        } else {
            size.min(MAX_MODEL_PAGE)
        };
        // Offsets count every listed model, so a rejection learned between two
        // pages cannot shift the second one.
        let mut rows = listing
            .models
            .iter()
            .enumerate()
            .skip(cursor.map_or(0, |cursor| cursor.offset as usize))
            .filter(|(_, (model, served))| *served && allowed(&model.id));
        let models: Vec<Value> = rows
            .by_ref()
            .take(size)
            .map(|(_, (model, _))| {
                let mut row = serde_json::Map::new();
                row.insert("name".to_owned(), format!("models/{}", model.id).into());
                if let Some(version) = &model.version {
                    row.insert("version".to_owned(), version.clone());
                }
                Value::Object(row)
            })
            .collect();
        let mut body = serde_json::json!({ "models": models });
        if let Some((offset, _)) = rows.next() {
            body["nextPageToken"] = ListingCursor {
                upstream_id,
                digest: listing.digest,
                offset: offset as u32,
            }
            .encode()
            .into();
        }
        Ok(Some(body))
    }
}
