# ADR 0016: Federated Proxy Authentication (RFC 7523 WIF) and Minimal Auth CLI

- Status: Accepted
- Date: 2026-12-02
- Related: [ADR 0012](0012-admin-identity-authentication-and-audit.md) (Admin identity authentication and audit), [ADR 0002](0002-json-library-strategy.md) (JSON library strategy)

## Context

Proxy downstream authentication in `cc-lb` (`BuiltinAuthn` + `KeyStore`) currently accepts only static, long-lived API keys (`x-api-key`, `x-goog-api-key`, or `Authorization: Bearer`). Static keys sit on developer disks or in shell environments, bypass identity-provider (IdP) controls such as MFA and device posture, and require manual issuance and revocation.

Observed client behavior (December 2026) splits across human and workload flows:

- **Claude Code (`2.1.333`)** natively supports Anthropic Workload Identity Federation (WIF) via RFC 7523 (`POST ${baseURL}/v1/oauth/token`, `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`). However, its native `oidc_federation` profile restricts `identity_token.source` to `"file"` (or a static environment variable) and does not execute external commands. For individual developers, it provides `apiKeyHelper`, which executes a configured command and parses JWT `exp` claims to refresh before expiry.
- **oh-my-pi (`19.4.0`)** uses its own minimal HTTP client rather than `@anthropic-ai/sdk` and has no native Anthropic WIF support. Instead, `models.yml` supports `!command` credentials with `authHeader: true`, invalidating cached command output (`invalidateCommandConfig`) and retrying automatically on HTTP `401`.
- **OpenCode, standard SDKs, and `curl`** accept short-lived `Authorization: Bearer <token>` headers directly.

Because `cc-lb` is open source, proxy federation cannot assume a single vendor such as Cloudflare Access. It must work across standard OIDC providers (Google Workspace, Okta, Microsoft Entra ID, Keycloak, Authentik, Dex, GitHub Actions, Kubernetes, GCP/AWS, and Cloudflare Access) while keeping the client-side credential helper small and auditable.

## Decision

### 1. Unified RFC 7523 Token Exchange (`POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`)

Expose a token exchange endpoint on the proxy listener implementing RFC 7523 (`grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`), wire-compatible with Anthropic WIF and standard OAuth clients:

- **Routes**: Mount both `POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token` (matching provider-scoped `ANTHROPIC_BASE_URL=.../anthropic` setups), register explicit templates in `proxy_route_template` to bound OTel/Prometheus label cardinality, and reject non-`POST` methods with `405` so requests never fall through to `/v1/{*path}`.
- **Request**: Accepts both `application/json` and `application/x-www-form-urlencoded` payloads containing `grant_type`, `assertion`, and optional `federation_rule_id`, `organization_id`, `service_account_id`, and `workspace_id`.
- **Response**: Standard OAuth 2.0 JSON (`access_token`, `token_type: "Bearer"`, `expires_in`) with `Cache-Control: no-store` and `Pragma: no-cache`. `expires_in` is clamped to `min(rule.token_ttl_secs, idp_exp - now, 3600)`.
- **Public endpoint exception (`AGENTS.md`)**: `POST /v1/oauth/token` (and its `/anthropic` alias) adds a new unauthenticated route on the proxy listener (approved for implementation). It enforces a strict request body cap (32 KiB max), an assertion cap (16 KiB max), per-IP token-bucket rate limiting (applied before body buffering/parsing), complete isolation from `lifecycle_handler` and upstream credentials, and `ExchangeRejectionGuard` defenses:
  - Auth/grant denials (`disabled`, `unsupported_grant_type`, `invalid_request`, `invalid_grant`, `access_denied`) apply a concurrency-bounded 50 ms rejection delay (up to 64 concurrent delays).
  - All exchange rejections (`disabled`, `rate_limited`, `unsupported_grant_type`, `invalid_request`, `invalid_grant`, `access_denied`, `temporarily_unavailable`) pass through a bounded audit token bucket (burst 10, 100 ms refill interval, max 4 concurrent 2 s audit writes) that records `federation_token_exchange_denied` entries in `audit_log_v1`; excess denials increment `cclb_federation_exchange_audit_suppressed_total` and are rolled up as `"suppressed_count"` on the next recorded denial audit entry.

### 2. Shared OIDC / JWKS Verification Engine

Promote `crates/cc-lb-admin/src/auth/jwks.rs` into a standalone verification crate (`crates/cc-lb-oidc`) shared by both the admin API and proxy federation without violating `check-proxy-admin-boundary.mjs` or `check-hotpath-firewall.mjs` (keep HTTP/JWKS clients separate from hot-path token verification):

- **Key resolution**: Support OIDC Discovery (`/.well-known/openid-configuration` → exact `issuer` verification → `jwks_uri`), explicit `jwks_uri` overrides (including Cloudflare Access `/cdn-cgi/access/certs`), and `inline_jwks` (zero outbound network calls).
- **Fetch & SSRF hardening**: Enforce `reqwest::redirect::Policy::none()`, `https://` by default (loopback `http://` allowed only via explicit dev/test opt-in), private/link-local/metadata IP SSRF blocking, 256 KiB response caps, and unknown-`kid` cooldown, token-bucket throttling, and failure backoff.
- **Algorithms & claims**: Verify asymmetric JWS algorithms (`RS256`, `PS256`, `ES256`, `ES384`, `EdDSA`) via the workspace `ring` crypto stack. Reject `alg=none` and symmetric `HS*` algorithms on external OIDC assertions. Validate `iss`, `aud` (string or array), `exp`, and `nbf` (60 s clock-skew leeway) both before and after JWKS resolution to prevent TOCTOU expiry.

### 3. Federation Data Model, Sync & Identity Contract

Following ADR 0012 §2, the canonical external identity key is `(authority, subject)` — i.e., `(issuer_url, sub)`. Accounts from different authorities are never merged automatically by email (OIDC Core §5.7). Rules matching on `email` or `email_domain` require `email_verified == true` by default unless a rule opts in explicitly for an IdP that omits that claim.

Configuration lives primarily in storage (SQLite + PostgreSQL) and Admin API/UI, with optional idempotent, fail-closed bootstrap seeding from `config.toml` that never re-enables admin-disabled issuers or rules on restart:

- **`federation_issuers` (`fdis_<uuid>`)**: `name`, `issuer_url`, `jwks_uri`, `inline_jwks`, `audiences`, `enabled`, `revision`, and timestamps.
- **`federation_rules` (`fdrl_<uuid>`)**: `issuer_id`, `name`, `match_claims` JSON (`sub` exact/prefix, `email`, `email_domain`, `groups`, or exact custom claims), `mapping_mode` (`explicit_principal` | `jit_human`), `target_principal_id`, `jit_template` (`allowed_models`, `allowed_upstreams`, `default_limits`), `token_ttl_secs` (default `900`, max `3600`), `enabled`, `revision`, and timestamps.
- **`principal_external_identities`**: Unique `(authority, subject) -> principal_id` binding table supporting atomic race-safe `jit_human` provisioning (`ON CONFLICT DO NOTHING` + re-read) and explicit bindings.
- **`federation_signing_keys`**: AEAD-encrypted (`cc-lb-aead`) Ed25519 signing keys (`kid`, `status: active | verify_only | retired`) with a partial unique index on `status = 'active'` and transactional conflict-safe bootstrap so multi-replica startups never mint competing active keys.
- **Multi-replica & split-mode convergence**: Add `ChangeChannel::Federation` and `ChangeChannel::FederationSigningKey` to `RuntimeChangeNotifier`, handle them in `NotifyListener`, and include federation/key revisions in `Reconciler::collect_revision_hash`.

### 4. Short-Lived Server-Signed Access Tokens (Ed25519 JWT) & `authn_rail` Integration

`POST /v1/oauth/token` issues short-lived Ed25519-signed JWTs (`typ: "at+jwt"`, `alg: "EdDSA"`, `kid`, `iss`, `sub: principal_id`, `jti`, `iat`, `exp`, `auth_kind: "federated"`, `rule_id`, `authority`, `ext_sub`) loaded in an `ArcSwap` signing/verifying key cache:

- **`authn_rail` invariant preserved**: `authenticate_first` in `crates/cc-lb-engine/src/authn_rail.rs` keeps its header-only signature and `trybuild` compile-fail proofs (`crates/cc-lb-engine/tests/trybuild/authn_rail/`). Hot-path claim parsing uses `sonic_rs::from_slice` per ADR 0002.
- **Read-your-own-writes & live revocation via `PrincipalView`**: Every verified JWT checks `PrincipalStatus::Active` in memory, blocking disabled principals immediately regardless of remaining TTL. On `jit_human` creation, the issuing node updates/rebinds its local `PrincipalView` synchronously before returning the JWT; if a valid Ed25519 federated JWT references a `sub` missing from a peer replica's `PrincipalView`, `authenticate_first` performs a bounded on-miss `PrincipalStore` check before rejecting `PrincipalMissing`.
- **Credential generalization**: Generalize `AuthnSuccess` / `Authenticated` with `CredentialKind::ApiKey` and `CredentialKind::Federated`. Expose `Authenticated::credential_subject_id()` (e.g., `fed:<principal_id>` for federated, `key_id` for API keys) so `LimitEngine`, `KeyConcurrencyManager`, `prompt_cache_token_scope`, and WebSocket turn ownership (`responses_websocket.rs`) stay stable across 15-minute JWT rotations (`jti` changes). Keep `request_events_v1.key_id` and `audit_log_v1.api_key_id` as `None`/`NULL` for federated tokens, allow `cache_keepalive::LifecycleKeepaliveContext::with_renewal` to accept `accounting_key_id: Option<String>`, and reject conflicting dual auth headers (`x-api-key` vs `Authorization: Bearer`) fail-closed while keeping identical dual headers compatible and scrubbing all downstream auth + ingress headers.
- **`GET /api/oauth/usage` policy**: Allow federated `PrincipalKind::Human` tokens (for developer statusline tools); reject `PrincipalKind::Machine` workload tokens (`403`).
- **Two-phase exchange audit with drained best-effort outcome**: Persist the correlated preparation record (`federation_token_exchange_prepared`, status `102`, sharing `request_id` with `(authority, subject)`, `rule_id`, `principal_id`, `kid`, and `jti`, `api_key_id = NULL`) synchronously as the final `.await` before re-checking assertion expiry and computing `expires_in`. If post-prepared validation fails, record `federation_token_exchange_denied` synchronously; if issuance succeeds, enqueue the final `federation_token_exchange` outcome record onto a bounded background writer (64 concurrent permits, 2 s write timeout) without awaiting before returning the token, close new outcome admission and drain in-flight outcome audits during graceful shutdown (`drain_outcome_audits`, 5 s budget), and report any queue saturation, write error, timeout, or post-drain shutdown rejection via `cclb_federation_exchange_outcome_audit_dropped_total` (`reason=queue_full|storage_error|timeout|shutting_down|shutdown_timeout`). Never store raw OIDC assertions, issued bearer tokens, or private signing keys.

### 5. Minimal Standalone Auth Helper CLI (`cc-lb-auth`)

Ship client-side token acquisition in a separate lightweight workspace crate (`crates/cc-lb-auth-cli`, binary `cc-lb-auth`) isolated from server dependencies (`wasmtime`, `sqlx`, `axum`, `tokio`, `opentelemetry`, `rust-embed`):

- **Audited minimal dependencies (`deny.toml`-compliant, no hand-rolled parsers)**:
  - HTTP/TLS: `ureq` v3 (`#![forbid(unsafe_code)]`, blocking-only, `default-features = false`, `rustls-no-provider` + workspace `ring` + `webpki-roots`, `max_redirects(0)`, 64 KiB response cap, 10 s timeouts).
  - CLI parsing: `lexopt` (zero transitive dependencies, zero proc-macros, `OsString`-native).
  - JSON & memory safety: Workspace `serde` + `serde_json`, `secrecy` (zeroize on drop), and Rust stdlib `std::fs::File::lock`.
- **Dynamic linking & keyring boundary**:
  - Never link `openssl`, `libdbus`, `libsecret`, `libsqlite3`, or `libcurl`.
  - **Linux**: Support static `*-unknown-linux-musl` builds (0 dynamic libraries) and `libc`-only glibc builds. Kernel keyring uses `linux-keyutils` (`keyctl` via `libc` syscalls, without `libdbus` or `libsecret`), targeting the UID's persistent kernel keyring (linked into the calling session for read/write possession, failing closed with guidance to set `keyring_backend = "file-0600"` when unavailable) so credentials remain consistent across login sessions, with explicit opt-in `0600` file storage for environments without persistent kernel keyrings.
  - **macOS**: Use `apple-native-keyring-store` (`Security.framework`) for signed releases, with an optional `/usr/bin/security` stdin delegation backend for unsigned/Nix local builds.
  - **Windows**: Use `windows-native-keyring-store` (system Win32 DLLs only).
  - **Lazy keyring initialization**: Profiles using external assertion commands (`cloudflared`, `gcloud`, etc.) or assertion files store no long-lived secrets and skip keyring initialization entirely, caching only the short-lived `cc-lb` JWT in a `0700`/`0600` runtime directory (`$XDG_RUNTIME_DIR` where available) via `O_NOFOLLOW`, UID/mode checks, atomic temp-file rename, and `File::lock`.
- **Hardening & commands**:
  - Execute `assertion_command` directly via `argv` (`execve`) without `/bin/sh -c`, and refuse group/world-writable config files.
  - **Read-only inputs vs. written state**: `config.toml` and `assertion_file` are only read, so symlinks are followed (Kubernetes projected ServiceAccount token, ConfigMap, and Secret volumes publish files through kubelet `AtomicWriter` symlinks: `name -> ..data/name`, `..data -> ..<timestamp>/`). The opened target must be a regular file (opened non-blocking so FIFOs are rejected instead of hanging) within 256 KiB (config) or 16 KiB (assertion). The config must also be owned by the current UID or root (ConfigMap mounts are root-owned `0444` in non-root containers; root can already rewrite the user's files) and not group/world-writable. Its cache and session identity canonicalizes the parent directory but keeps the file name, so a kubelet `..data` swap does not change it. Because the assertion's contents are sent to the token endpoint, its symlink chain must stay inside the directory that contains the configured path, so whoever can replace an entry there cannot redirect another readable file. On Unix the lookup is anchored to that opened directory: each component is opened with `openat(O_NOFOLLOW)` from the previous directory descriptor, relative link targets are expanded in user space, absolute targets and `..` above the directory are refused, and expansion stops after 40 links. No path is checked and then reopened, so swapping an intermediate directory cannot redirect the read. Directory descriptors are opened search-only on Linux (`O_PATH`) and macOS (`O_SEARCH`), so the walk needs the same permissions as a path lookup there; other Unix targets open them read-only and need read permission on those directories. If a component disappears mid-lookup, for example because a kubelet `..data` swap removed a generation, the lookup restarts from a freshly opened parent (up to three attempts). Kubernetes mounts satisfy these rules because their links are relative. Windows has no `openat`; there the CLI canonicalizes the path, requires the target to stay inside the directory, and opens it in a separate step, which allows absolute in-directory links and leaves a check-then-open window. Paths the CLI writes keep their hardening: the token cache refuses symlinks via `O_NOFOLLOW`, and the `file-0600` keyring refuses symlinked secret files on read and delete while writes atomically replace the directory entry without following it. Both enforce current-UID ownership and `0600`/`0700`.
  - **Plain HTTP boundary**: Endpoints require `https://`. The explicit per-profile `allow_insecure_http = true` opt-in permits `http://` for loopback hosts on every endpoint. Only the cc-lb exchange endpoint (`proxy_url`, `token_endpoint`) also accepts Kubernetes Service DNS names (`<service>.<namespace>.svc` or `<service>.<namespace>.svc.cluster.local`), so in-cluster workloads can reach a ClusterIP Service without TLS. OIDC endpoints, which receive refresh tokens, keep the loopback-only rule. IP literals, external hostnames, and single-label names stay rejected because nothing distinguishes them from routes that leave the cluster. The check trusts cluster DNS for the name: an `ExternalName` Service can still resolve off-cluster, and connection-time address checks cannot tell pod or Service CIDRs apart portably. With the opt-in, the assertion and the short-lived bearer token cross the network in plaintext. The guide documents both risks and limits the opt-in to namespaces the operator controls on trusted or mesh-encrypted networks.
  - Subcommands: `token` (for `apiKeyHelper` and oh-my-pi `!command`), `login` (OIDC Discovery + PKCE on `127.0.0.1:0` or Device Flow), `status`, and `logout`.
  - Enforce dynamic-link checks (`ldd` / `otool -L`), `cargo deny check`, and `cargo audit --deny warnings` in CI.
- **Installation & release distribution**:
  - Prebuilt `cc-lb-auth` archives (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, and `x86_64-pc-windows-msvc` with static MSVC CRT) and `cc-lb-auth-v<version>-SHA256SUMS.txt` are built from the immutable `cc-lb-v<version>` release tag by `.github/workflows/publish-auth-cli.yml` and attached to each server GitHub Release.
  - Supported installation paths are the SHA-256-verifying installers (`scripts/install-auth.sh` on macOS/Linux, `scripts/install-auth.ps1` on Windows) or building from a pinned checkout (`cargo install --path crates/cc-lb-auth-cli --locked`).

## Consequences

- **Benefits**: Eliminates static API keys on developer workstations and CI runners; enforces IdP MFA, device posture, and fast principal disabling; supports both human helpers (`apiKeyHelper`, oh-my-pi `!command`) and native WIF workloads through one server protocol; keeps prompt-cache affinity and rate limits intact across JWT rotations; keeps the client CLI binary small with zero OpenSSL or C D-Bus dynamic dependencies and SHA-256-verified cross-platform release binaries.
- **Trade-offs**:
  - An active short-lived JWT remains valid until `exp` unless its principal is disabled or its signing key is retired; per-token revocation (`jti` denylist) is deferred until required.
  - Adding `POST /v1/oauth/token` (and `/anthropic/v1/oauth/token`) expands the public proxy surface and requires strict rate/size/audit defenses.
  - Client releases track the server workspace tag (`cc-lb-v<version>`) rather than publishing `cc-lb-auth-cli` to crates.io.

## Addendum: audience filters and rule selection (2026-12-10)

Rules can restrict the verified `aud` claim with `audiences_any`, a list drawn from the issuer's trusted audiences. The same intersection check applies to string and array claims. `exact_claims` retains scalar equality.

An exchange hint selects only the rule with that ID if it is enabled and matches. Without a hint, exchange and `proxy_header` authentication discard broader matching rules and require one most specific match. Equivalent or incomparable surviving rules deny access, even if they target the same principal. Rule names order the admin display only. Exchange audit records ambiguity and candidate rule IDs without disclosing them to clients.
