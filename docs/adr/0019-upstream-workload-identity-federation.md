# ADR 0019: Two-Stage Upstream Workload Identity Federation (WIF)

- Status: Accepted
- Date: 2026-12-17
- Related: [ADR 0015](0015-vertex-ai-gemini-upstreams.md) (Vertex AI Gemini upstreams), [ADR 0016](0016-federated-proxy-authentication-and-minimal-auth-cli.md) (Federated proxy authentication)

## Context

Previously, non-subscription upstreams in `cc-lb` relied on static long-lived secrets encrypted at rest (API keys for Anthropic, OpenAI, Gemini, xAI, Vertex API keys, or static JSON credentials for `vertex_credential`). Only `VertexCredential` had limited ambient GCP support, tightly coupled to Google-specific types.

Operators running `cc-lb` in Kubernetes (GKE, EKS, AKS, self-hosted clusters), cloud VMs (GCE, EC2, Azure VM), or SPIFFE-enabled hosts need **upstream Workload Identity Federation (WIF)**: exchanging short-lived local workload assertions for short-lived upstream provider tokens across **Anthropic**, **OpenAI**, and **Google Cloud (Vertex AI / Gemini)** without storing long-lived upstream API keys or static service account JSON files.

## Decision

### 1. Orthogonal Model 2A (`UpstreamKind x CredentialMode`)

Preserve the wire-stable `UpstreamKind` enum (`cc-lb-plugin-wire` ABI stability) and introduce an orthogonal `credential_mode: StoredSecret | Oauth | Wif` plus non-secret `wif_config: Option<WifConfig>` (`upstream_wif_config_v1` + `upstream_spec_v1`):

- **WIF-enabled combinations**:
  - `(AnthropicApiKey, Wif)`: uses `AnthropicRfc7523` (`POST https://api.anthropic.com/v1/oauth/token`, JSON RFC 7523 `jwt-bearer`), sending `Authorization: Bearer <token>` on `/v1/messages`.
  - `(OpenaiApiKey, Wif)`: uses `OpenaiRfc8693` (`POST https://auth.openai.com/oauth/token`, JSON RFC 8693), sending `Authorization: Bearer <token>` on `/v1/responses`, `/v1/chat/completions`, and Realtime WebSockets.
  - `(VertexCredential, Wif)`: `live_eligible() == true` (Gemini Live WebSocket eligible), uses `GoogleSts` (`POST https://sts.googleapis.com/v1/token` + optional IAM `:generateAccessToken`) or `GoogleDirectMetadata` (`169.254.169.254` `/token` without STS hop).
  - `(GeminiApiKey, Wif)`: `live_eligible() == false` (Gemini Live WebSocket does not accept WIF OAuth bearer tokens cleanly on Gemini API key upstreams; standard Gemini REST paths use the bearer minter when enabled).
  - `xAI`: WIF is not offered (`wif_descriptors` empty).
- `Muse`: WIF is not offered (`wif_descriptors` empty). Meta documents no workload token exchange; see [ADR 0020](0020-muse-provider.md).

### 2. Two-Stage Crate & Runtime Split

Split WIF into pure HTTP-less signing/protocol builders (`crates/cc-lb-wif`, runtime-agnostic types in `crates/cc-lb-domain/src/wif.rs` and `crates/cc-lb-provider-spi/src/wif.rs`) and sandboxed/local I/O runtime sources (`crates/cc-lb-wif-runtime`):

- **Stage 1 (`[[upstream_wif.identities]]` / `WifSubjectSource` -> `SubjectProof`)**: Operators declare named deployment-owned identities (`UpstreamWifIdentityConfig` with `id`, `label`, `kind`, `allowed_providers`, `fixed_audience`, `issuer_url`, `jwks_public_hint`, and kind-specific source fields) under `[[upstream_wif.identities]]`, while `WifConfig` binds `identity_id` + optional `audience_override` (keeping legacy inline `subject_source` 100% compatible without SQL migrations). Stage 1 runtime adapters:
  - `file`: Root-jailed reader (`[upstream_wif.allowed_file_roots]`). On Unix uses `rustix::fs::openat` with `O_NOFOLLOW | O_CLOEXEC` for final leaves and resolves symlinks strictly confined inside `allowed_file_roots` (up to 8 hops, supporting Kubernetes projected ServiceAccount volume symlinks) while blocking escaping symlinks; non-Unix verifies canonical containment within `allowed_file_roots`.
  - `k8s_token_request`: In-cluster Kubernetes ServiceAccount `TokenRequest` API (`/var/run/secrets/kubernetes.io/serviceaccount/token` + `ca.crt`).
  - `gcp_metadata`: Metadata server (`169.254.169.254`) `/identity` (for `GoogleSts` / Anthropic / OpenAI) or direct `/token` (`GoogleDirectMetadata`).
  - `aws_sts`: IMDSv2-only (`PUT /latest/api/token`, no IMDSv1 fallback) / IRSA / ECS / env credentials -> `ring::hmac` + `sha2` SigV4 presigned `GetCallerIdentity` (`GoogleSts` only; rejected for Anthropic/OpenAI).
  - `azure_imds`: Azure IMDS (`169.254.169.254/metadata/identity/oauth2/token`, `Metadata: true`), paired with Entra App Registration URIs (`api://<APP_ID>`) via `expected_audience` / `audience_override` (including `GoogleSts.expected_audience` when GCP configures custom Allowed audiences).
  - `spiffe_socket`: `h2` + `UnixStream` minimal protobuf `FetchJWTSVID` over identity `socket_path` or `[upstream_wif.spiffe_socket_path]`.
- **Stage 2 (`WifExchangeConfig` -> cached token)**: `TwoStageWifMinter` coalesces concurrent exchanges and refreshes short-lived tokens before expiry. Transient failures back off per replica. An explicit rejection of the configured grant or scope uses the same persistent credential failure flow as a disconnected OAuth account. Billing refusals suspend the upstream until a leased inference check succeeds.

### 3. Security Guardrails

1. **`DeploymentOwned` runtime policy**: `[upstream_wif]` host/filesystem/socket/identities settings are editable only in `config.toml` / Helm and rejected at runtime admin config writes.
2. **Confused-deputy audience check**: `verify_jwt_audience` verifies Stage 1 JWT `aud` matches `expected_audience` (or `GoogleSts.expected_audience` when set) before transmitting the assertion to Stage 2.
3. **Hardcoded Stage 2 HTTPS transport**: Stage 2 HTTP client rejects redirects (`Policy::none()`), caps responses at 64 KiB, enforces a 30 s timeout, and requires HTTPS (`HardenedHttpsTransport`, loopback HTTP permitted only when explicitly listed in `[upstream_wif.allowed_upstream_hosts]`).
4. **Validated `base_url`**: Custom upstream `base_url` is validated both at Admin API write time and runtime signer build time (`validate_wif_base_url`).
5. **Isolated Stage 1 transport**: Local metadata/K8s/socket Stage 1 calls use `LocalPlatformTransport`, physically separate from upstream egress.
6. **Zero secret or path leakage**: `GET /admin/v1/upstreams/catalog`, `POST /admin/v1/upstreams/wif/inspect-stage1`, and `POST /admin/v1/upstreams/wif/preflight` sanitize all outputs — never returning raw Stage 1/2 tokens or deployment filesystem/socket paths.
7. **Atomic `stored_secret -> wif` transition**: `PUT /admin/v1/upstreams/{id}/wif-credential` atomically deletes `upstream_secrets` and the previous access snapshot, updates `credential_mode = 'wif'` and `wif_config`, and bumps `revision` / `owner_epoch`. Anthropic WIF upstreams participate in API-key usage polling on the Anthropic origin. The poller requires the token's granted `org:admin` scope and attributes the report to the service account. Other WIF upstreams remain excluded.
8. **Hotpath & authn rail isolation**: `authn_rail` and hot-path routing (`check-hotpath-firewall.mjs`) remain untouched; token minting stays behind `dynamic_view_builder` and the signer trait.
9. **Fail-closed split admin preflight**: `cc-lb-admin-server` (without local proxy host roots/metadata access) refuses live preflight and requires `skip_preflight = true` or integrated deployment preflight.

## Consequences

- Operators manage Anthropic, OpenAI, and Google WIF upstreams uniformly via `GET /admin/v1/upstreams/catalog`, `POST /admin/v1/upstreams/wif/inspect-stage1` (live claim inspection + 24-cell provider registration guidance), `POST /admin/v1/upstreams/wif/preflight` (3-stage check), `POST /admin/v1/upstreams`, `PUT /admin/v1/upstreams/{id}/wif-credential`, and Admin Web (`/settings` + `/upstreams`).
- Switching a stored-secret upstream to WIF removes its encrypted API key immediately with no downtime while old dynamic views finish draining.
