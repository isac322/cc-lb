# ADR 0018: Admin RBAC authorization

- Status: Accepted
- Date: 2026-12-14
- Related: [ADR 0012](0012-admin-identity-authentication-and-audit.md) (Admin identity authentication and audit), [ADR 0016](0016-federated-proxy-authentication-and-minimal-auth-cli.md) (Federated proxy authentication)

## Context

ADR 0012 gives the admin API a verified, provider-neutral `AdminIdentity` but initially admits every verified identity as a full administrator. Operators need read-only and delegated access without letting a software update silently widen anyone's grants. They also need to stage enforcement and recover access without delegating the power to reopen the admin surface. This change does not alter proxy authentication or federation under ADR 0016.

## Decision

### 1. Request authorization and rollout modes

Keep the existing `AdminIdentity` boundary and credential arbitration. Missing, invalid, or ambiguous credentials are rejected as before. One default-deny middleware matches the HTTP method and the router's matched path before reading the body; inherited `HEAD` uses the `GET` mapping. Each ordinary route has one permission and one response shape for all callers. Missing mappings fail closed in every mode, and a test fails if an authenticated admin route has no mapping. This applies to registered routes. A path or method that matches no route returns 404 or 405 after authentication, without a policy check. A body field or query flag never substitutes for a grant; reject privileged inputs that belong on another route. Filters narrow data, not access. The UI presents the server's decisions and is not an authorizer.

| Mode | Mapped ordinary admin routes for an eligible, authenticated actor |
|---|---|
| `off` | Allow without checking the route grant. |
| `shadow` | Allow; record `shadow_would_deny` if lack of the grant would deny the request in enforce. |
| `enforce` | Require the route grant; otherwise return `403`. |

RBAC reads and mutations enforce their own policy in **every** mode. Disabled actors, kind mismatches, storage errors and unreadable policy fail closed regardless of mode. Public health and readiness, the metrics listener, proxy token exchange, principal usage endpoints outside the admin router, and other proxy routes are outside this policy.

`GET /admin/v1/auth/session` and `GET /admin/v1/connect` are the only authenticated, permission-free admin routes. The second gives the Connect page what a person needs to set up their own tool: the public proxy URL, whether proxy keys are off, whether a principal exists, whether federation is on, and the sign-ins on offer, without claims, target principals, or hidden and disabled issuers. The first returns the verified identity, grants resolved from the current primary read, mode, catalog version, the caller's enrollment ID and etag when present, and the settings etag for transitions. The etags are compare-and-set (CAS) preconditions only, not grant validators. The session response is not cacheable.

### 2. Catalog and route boundaries

The binary owns the 51 permission names, risk labels and route/data boundaries. Effective grants are the flat union of adopted permissions from active roles. There is no inheritance, scope, wildcard or implication from write to read. A custom role is an explicit list that releases never edit. Viewer starts with the seven marked permissions. Admin's release definition contains all 51, including the five RBAC permissions and the separate keepalive mutation; a bound Admin receives only the adopted list.

★ marks risk for review, audit and default-role eligibility; it confers no authority and never replaces a route split. ★ means the grant does one of these: admits a credential or bearer, admits executable code onto the proxy path, rewrites who may administer the process (including granting a permission the actor does not hold), or exports a file that contains those secrets. Cost, capacity, availability and ordinary routing edits are not ★. `config:update` retains its catalog star; it cannot change admin admission or the policy database target under this ADR.

| Permission | Meaning | Viewer | ★ |
|---|---|---|---|
| `usage:read` | Dashboard summary and usage, and upstream usage including `project_id` | Yes | |
| `quotas:read` | Normalized quota windows, series, credits, aggregates and pool history | Yes | |
| `status:read` | Version, replica, public proxy URL and apply errors | Yes | |
| `upstreams:read` | List, detail, warmup config and attempts with the redactions below | Yes | |
| `principals:read` | Principals, model allow-list and router terminal | Yes | |
| `plugins:read` | Registry metadata and references, not wasm | Yes | |
| `request_events:list` | Recent events with linkage metadata, and histogram | Yes | |
| `request_events:get` | Event detail, delta and SSE | No | |
| `audit_logs:read` | Audit query, including actor email | No | |
| `config:read` | Redacted editor and revision history | No | |
| `config:export` | Download draft TOML with file secrets restored | No | ★ |
| `config:update` | Put, validate and publish configuration drafts subject to deployment-owned exclusions | No | ★ |
| `resources:export` | Bulk inventory including plugin chain config | No | |
| `upstreams:create` | Create a row without credentials or a destination override | No | |
| `upstreams:update` | Update ordinary settings or detach a warmup dialect plugin; cannot change credentials or their destination override | No | |
| `upstreams:delete` | Soft-delete an upstream | No | |
| `upstreams:read_account` | Subscription metadata, OAuth status, limit-reset lists and redacted claim history | No | |
| `upstreams:probe` | Preflight a caller-supplied key | No | |
| `upstreams:probe_stored` | Recheck, workspaces and metadata refresh using a stored credential | No | |
| `upstreams:warmup` | Fire warmup now | No | |
| `upstreams:claim_limit_reset` | Spend a provider coupon | No | |
| `upstream_credentials:update` | Install a credential, set or clear its destination, start or complete OAuth, or create an upstream from an OAuth draft | No | ★ |
| `openai_org_credential:read` | Organization credential hint, status and revision only | No | |
| `openai_org_credential:update` | Install the deployment-wide OpenAI organization admin key | No | ★ |
| `principals:create` | Create a principal without keepalive settings | No | |
| `principals:update` | Patch, enable, disable, update models or update router terminal | No | |
| `principals:delete` | Soft-delete a principal | No | |
| `cache_keepalive:read` | List and detail with session hashes and costs, not prompts or models | No | |
| `cache_keepalive:update` | Set keepalive on its dedicated route | No | |
| `principal_keys:list` | Key ID, label, last four, revocation and last-used metadata | No | |
| `principal_keys:issue` | Issue a key and return plaintext once | No | ★ |
| `principal_keys:revoke` | Revoke a key | No | |
| `federation_issuers:read` | Issuer, JWKS and audiences | No | |
| `federation_issuers:write` | Create, patch or delete a trust anchor | No | ★ |
| `federation_rules:read` | Matchers and JIT template | No | |
| `federation_rules:write` | Create, patch or delete a rule that mints or maps principals | No | ★ |
| `federation_identities:read` | Subject and email snapshot | No | |
| `federation_identities:delete` | Unlink one identity | No | |
| `federation_signing_keys:read` | Public keys | No | |
| `federation_signing_keys:rotate` | Mint an Ed25519 signing key | No | ★ |
| `federation_signing_keys:retire` | Move a verify-only key to retired | No | |
| `plugins:upload` | Admit wasm | No | ★ |
| `plugins:update` | Update registry label only | No | |
| `plugins:delete` | Plain registry delete and unreferenced wasm GC | No | |
| `plugin_chains:read` | Principal chains, default chains and entries, including config | No | |
| `plugin_chains:update` | Principal and default chain mutations, including plugin deletion with references | No | ★ |
| `admin_roles:read` | Read catalog, roles and proposals without secrets or credentials | No | |
| `admin_roles:write` | Create and change role definitions under the operation rules below | No | |
| `admin_role_bindings:read` | Read actors and assignments | No | |
| `admin_role_bindings:write` | Change assignments, actor status and default under the operation rules below | No | |
| `admin_roles:escalate` | Grant a permission the actor does not hold; does not authorize an operation on its own | No | ★ |

The owner accepted the six catalog recommendations:

1. Viewer sees the recent-event list and histogram, including `thread_id`, `observed_session_id`, `claude_agent_id`, `claude_parent_agent_id`, `parent_session_id` and `upstream_error_message` on list items, but no prompt or body. Detail, delta and SSE stay out of Viewer.
2. `upstreams:read` keeps the API-key family prefix plus last four; the hint must never equal the key. Raw Vertex principals are removed for everyone, not hidden behind a new permission.
3. Principal key listing stays out of Viewer.
4. Federation issuer, rule and public signing-key reads stay out of Viewer. Identity read is separate and also stays out.
5. The redacted config editor and history stay out of Viewer.
6. Provider spend alone does not earn ★: warmup, claiming a reset and configuring keepalive remain unstarred.

#### Ordinary route map

Paths are relative to `/admin/v1`. The baseline has 99 routes: the session exception and 98 mapped routes. Dedicated routes introduced by this decision are marked **new**. The five RBAC permissions govern the separate control-plane operations in §4.

| Decision | Methods and paths |
|---|---|
| Session exception | `GET /auth/session`, **new** `GET /connect` |
| `audit_logs:read` | `GET /audit` |
| `config:read` | `GET /config/editor`, `GET /config/history`, `GET /config/history/{revision}` |
| `config:update` | `PUT /config/draft`, `POST /config/draft/validate`, `POST /config/save` |
| `config:export` | `POST /config/draft/download` |
| `usage:read` | `GET /dashboard/summary`, `GET /dashboard/usage`, `GET /upstreams/{id}/usage` |
| `request_events:list` | `GET /events/recent`, `GET /events/histogram`, `GET /events/oldest` |
| `request_events:get` | `GET /events/detail`, `GET /events/delta`, `GET /events/stream` |
| `quotas:read` | `GET /subscription-quotas/latest`, `GET /subscription-quotas/series`, `GET /subscription-quotas/credit-history`, `GET /subscription-quotas/aggregate`, `GET /subscription-quotas/pool-history` |
| `upstreams:read` | `GET /upstreams`, `GET /upstreams/{id}`, `GET /upstreams/{id}/warmup`, `GET /upstreams/{id}/warmup/attempts` |
| `upstreams:create` | `POST /upstreams` |
| `upstreams:update` | `PUT /upstreams/{id}`, `PATCH /upstreams/{id}`, `DELETE /upstreams/{id}/warmup-dialect-plugin` |
| `upstreams:delete` | `DELETE /upstreams/{id}` |
| `upstreams:probe` | `POST /upstreams/preflight` |
| `upstreams:probe_stored` | `POST /upstreams/{id}/preflight`, `GET /upstreams/{id}/workspaces`, `POST /upstreams/{id}/subscription-metadata/refresh` |
| `upstreams:read_account` | `GET /upstreams/{id}/subscription-metadata`, `GET /upstreams/{id}/oauth/status`, `GET /upstreams/limit-resets`, `GET /upstreams/{id}/limit-resets`, `GET /upstreams/{id}/limit-resets/history` |
| `upstream_credentials:update` | `POST /upstreams/{id}/oauth/start`, `POST /upstreams/{id}/oauth/complete`, `POST /oauth/draft/start`, `POST /oauth/draft/complete`, `POST /upstreams/from-oauth-draft`, **new** `PUT /upstreams/{id}/api-key`, **new** `PUT /upstreams/{id}/google-credential`, **new** `PUT /upstreams/{id}/oauth-credential`, **new** `PUT /upstreams/{id}/destination` |
| `upstreams:warmup` | `POST /upstreams/{id}/warmup/fire-now` |
| `upstreams:claim_limit_reset` | `POST /upstreams/{id}/limit-resets/claim` |
| `openai_org_credential:read` | `GET /openai/organization-credential` |
| `openai_org_credential:update` | `PUT /openai/organization-credential` |
| `principals:read` | `GET /principals`, `GET /principals/{id}`, `GET /principals/{id}/allowed_models`, `GET /principals/{id}/router-terminal` |
| `principals:create` | `POST /principals` |
| `principals:update` | `PATCH /principals/{id}`, `POST /principals/{id}/enable`, `POST /principals/{id}/disable`, `PUT /principals/{id}/allowed_models`, `PUT /principals/{id}/router-terminal` |
| `principals:delete` | `DELETE /principals/{id}` |
| `principal_keys:list` | `GET /principals/{id}/keys` |
| `principal_keys:issue` | `POST /principals/{id}/keys` |
| `principal_keys:revoke` | `POST /principals/{id}/keys/{key_id}/revoke` |
| `cache_keepalive:read` | `GET /principals/{principal_id}/cache-keepalive`, `GET /principals/{principal_id}/cache-keepalive/detail` |
| `cache_keepalive:update` | **new** `PUT /principals/{id}/cache-keepalive` |
| `federation_issuers:read` | `GET /federation/issuers`, `GET /federation/issuers/{id}`, `GET /federation/connect` |
| `federation_issuers:write` | `POST /federation/issuers`, `PATCH /federation/issuers/{id}`, `DELETE /federation/issuers/{id}`, `PUT /federation/connect` |
| `federation_rules:read` | `GET /federation/rules`, `GET /federation/rules/{id}` |
| `federation_rules:write` | `POST /federation/rules`, `PATCH /federation/rules/{id}`, `DELETE /federation/rules/{id}` |
| `federation_identities:read` | `GET /federation/identities` |
| `federation_identities:delete` | `DELETE /federation/identities/{id}` |
| `federation_signing_keys:read` | `GET /federation/signing-keys` |
| `federation_signing_keys:rotate` | `POST /federation/signing-keys/rotate` |
| `federation_signing_keys:retire` | `POST /federation/signing-keys/{kid}/retire` |
| `plugins:read` | `GET /plugins/registry`, `GET /plugins/registry/{id}`, `GET /plugins/registry/{id}/references` |
| `plugins:upload` | `POST /plugins/wasm` |
| `plugins:update` | `PATCH /plugins/registry/{id}` |
| `plugins:delete` | `DELETE /plugins/registry/{id}`, `POST /plugins/wasm/gc` |
| `plugin_chains:read` | `GET /principals/{principal_id}/plugin-chain`, `GET /plugin-chain-entries/{id}`, `GET /plugins/default-chains`, `GET /plugins/default-chain-entries/{id}` |
| `plugin_chains:update` | `POST /principals/{principal_id}/plugin-chain`, `POST /principals/{principal_id}/plugin-chain/reorder`, `DELETE /plugin-chain-entries/{id}`, `POST /plugins/default-chains`, `PUT /plugins/default-chains/shape`, `POST /plugins/default-chains/reorder`, `DELETE /plugins/default-chain-entries/{id}`, **new** `POST /plugins/registry/{id}/delete-with-references` |
| `status:read` | `GET /status` |
| `resources:export` | `GET /export` |

#### Required data boundaries and splits

- The config history list returns revision, timestamp and `has_config`. `GET /admin/v1/config/history/{revision}` returns that version's file configuration to `config:read`, stored and returned with the same secrets redacted as in the editor. The editor redacts file secrets, including `oauth.antigravity.client_secret`, using the storage URL sentinel treatment. Expired-draft removal moves off the editor GET to a draft write or a startup sweep. Draft download restores file secrets and requires `config:export`, not `config:update` or `resources:export`. Inventory export retains arbitrary plugin chain config for backup, uses `oauth_credentials_present` only on upstream rows, and returns neither wasm nor key plaintext.
- Ordinary upstream create, PUT and PATCH reject `api_key_value`, Google credentials, imported OAuth bundles, `base_url`, and `clear_base_url`, even if present as `null`. The destination is part of the credential boundary, including on an empty upstream. Install a credential and its destination in one write through the credential routes, or set or clear the override through `PUT /upstreams/{id}/destination` with `If-Match`. Regional Vertex project and location remain ordinary settings; without an override they select a Google endpoint. Empty upstreams use `upstreams:create`; creating from an OAuth draft requires only `upstream_credentials:update` because the row and token are inseparable. OAuth start returns bearer-class `state_token` and device `user_code` under that credential permission.
- Account reads may expose email, account ID, plan or raw profile. Decrypting a token to obtain an account ID is not a provider call and does not make a metadata GET a probe. Remove `actor` from limit-reset claim history for everyone; retain outcomes and keep actor attribution on the audit route. Upstream usage stays on `usage:read`. Stored preflight, workspaces and metadata refresh are separate from pasted-key preflight; warmup and reset claim do not additionally require `upstreams:probe_stored`. Metadata refresh must not refresh or persist a token: a stale token returns `409`. Metadata GET does not acquire the refresh call. Remove `raw_summary` and `raw_fallback` from quota latest for all callers. Any later provider-document route would use `upstreams:read_account`, not a new raw quota permission.
- Stop persisting Vertex `client_email`, `client_id` and `target_email` as `key_hint`; omit raw principal identifiers and `principal_hint` from upstream list and detail for all callers. On list, detail and both warmup GETs, expose only dialect plugin registry ID, wire version and `config_set`. Omit the warmup provider `error_detail` and keep the outcome enum. Return only the remediation code in `api_key_access.last_error`. A PATCH can replace dialect config or omit it to leave it unchanged. Any later readback goes on a GET under `plugin_chains:read`. Chain reads themselves retain arbitrary config; principal and default chain writes share `plugin_chains:update`.
- Reject `cache_keepalive` on principal create and PATCH; use the dedicated keepalive route. Reject `?cascade=references` on the plain registry DELETE with `400`; use delete-with-references under `plugin_chains:update` alone, including deletion of the registry object. Wasm GC removes unreferenced blobs only. Federation identity unlink is distinct from rule mutation, and signing-key retirement is distinct from rotation.
- Audit side effects on reads do not change their permissions: audit query, key listing, export, config history and event detail retain the audit coverage from ADR 0012. Keep filters, including `principal_id`, as row constraints. Do not vary the same route's payload by a second grant.

### 3. Stored policy

Entity IDs and permission names are text. Timestamps are Unix seconds. Etags are nonnegative counters exposed as opaque preconditions. Columns are non-null unless marked `?`. All foreign keys use `ON DELETE RESTRICT`.

| Table | Columns and constraints |
|---|---|
| `rbac_settings` | Integer `id` PK with `CHECK(id=1)`; checked `mode` enum; `default_role_id?` FK to roles (any live role, or null); `etag`; nonnegative `catalog_epoch`; `admission_profile_fingerprint?` (null only before first admin initialization). Seed `(1, off, null, 0, 0, null)`. |
| `rbac_roles` | `id` PK, `key`, `name`, `kind` (`builtin`/`custom`), `etag`, `pending_release?`, `pending_epoch?`, `deleted_at?`. Partial unique `(key) WHERE deleted_at IS NULL`. Reserve `(builtin:viewer, viewer)` and `(builtin:admin, admin)` for built-ins; built-ins cannot be soft-deleted. Pending fields are both null or both set, and can be set only on built-ins. |
| `rbac_role_permissions` | `role_id` FK, `permission`; PK `(role_id, permission)`. The adopted list. |
| `rbac_role_pending_permissions` | `role_id` FK, `permission`; PK `(role_id, permission)`. Only startup reconciliation stages it; `pending_release` marks presence even when the candidate is empty. Never joined for authorization. |
| `rbac_actors` | `id` PK, `authority`, `subject`, `kind` (`human`/`service`), `email?`, `display_name?`, `first_seen_at`, `disabled_at?`, `etag` for actor status and its binding set. Unique `(authority, subject)` across all rows, including disabled tombstones. |
| `rbac_role_bindings` | `id` PK, `actor_id` FK, `role_id` FK, `deleted_at?`. Partial unique `(actor_id, role_id) WHERE deleted_at IS NULL`; index live bindings by `(role_id, actor_id)`. No generation pointer. |
| Existing `audit_log_v1` | Existing actor fields and structured payload for policy edits, binding source and rollout activity. |

Actors, roles and bindings retain stable identities. Soft-delete a custom role and its live bindings in one transaction. Grants require both a live binding and a live role. A rebind creates a new binding; it never undeletes one. Permission rows represent current sets, not history. There is no role-history table, permission-catalog or alias table, loaded-token bit or `last_seen_at`.

### 4. Control-plane operations, enrollment and managers

Resolve the actor's pre-write grants under the policy lock. Validate the **entire destination grant**, not just the additions or the permissions this writer recognizes. `admin_roles:escalate` waives only the possession check, never the operation's own capabilities, compatibility checks or the manager invariant. The checks below are explicit control-plane rules, not additional permissions inferred from a field or flag.

| Operation | Authority and effect |
|---|---|
| First-sight enrollment | System write for a verified new non-break-glass identity. No caller grant required. Policy lock, profile fence, catalog epoch and Viewer eligibility still apply. |
| Read catalog, roles and proposals | `admin_roles:read`. |
| Read actors and assignments | `admin_role_bindings:read`. |
| Create a custom role | `admin_roles:write` plus possession of the full proposed list or `admin_roles:escalate`. Create no bindings. Return the committed role ID and etag. |
| Save a custom role or Apply a built-in proposal | `admin_roles:write` **and** `admin_role_bindings:write`, plus possession of the full destination or `admin_roles:escalate`. Custom Save replaces the list for every holder. Built-ins reject custom edits. |
| Delete a custom role | Both write capabilities. Revoke live bindings with the deletion; no possession check for removed grants. |
| Bind or replace an assignment | `admin_role_bindings:write` plus possession of the entire adopted target or `admin_roles:escalate`. The target actor and role must be live. Enforce at most one built-in assignment per actor under the lock. Replace it atomically and preserve custom bindings. |
| Unbind | `admin_role_bindings:write`; no possession check. |
| Disable or re-enable an actor | `admin_role_bindings:write`. Disable retires live bindings in the same transaction. Re-enable clears `disabled_at` without restoring grants or triggering the default. |
| Set or clear the default | `admin_role_bindings:write`. Setting also requires possession of the target role's adopted permission set or `admin_roles:escalate`. Clearing grants nothing. |
| Advance `off → shadow → enforce` | Live human holding all three manager capabilities, or verified break-glass. Adjacent steps only. Entering enforce also checks readiness and the manager invariant. |
| Any downgrade, including `enforce → shadow` | Verified break-glass only. There is no `rbac_settings:update`. |
| View as role (`X-CC-LB-View-As-Role`) | Caller holding `admin_roles:read` or verified break-glass. Strictly down-scopes effective permissions to `caller_grants ∩ target_role_grants` (never escalates, disables break-glass bypass/downgrade), enforces ordinary routes and projections even in `off`/`shadow`, allows writes permitted by the intersection, and preserves the real authenticated actor with `view_as_role` in audit payloads. |

Enroll by verified `(authority, subject)`, never by email or provider alias. Kind is an eligibility check, not a separate identity key. On mismatch, deny the current identity; correct the issuer or explicitly bind a distinct verified replacement. Do not edit the kind, transfer grants or enroll a second row automatically. Store first-seen email and display name snapshots; use current verified claims for the session and audit.

The default starts unset. Any live role (built-in or custom) may be selected as the default, subject to the caller possessing its adopted permissions or `admin_roles:escalate`. Only a new human can receive it, in the same transaction as enrollment. Deleting a custom role that is currently the default is rejected until the default is cleared or changed. If a stored default is missing during enrollment, insert the actor without a binding and audit `missing_default_role`. Changing the default does not backfill or rebind anyone; updating a role or applying a built-in proposal changes grants for all holders. In the admin UI, selecting a default role that includes write, ★ higher-risk, or RBAC management permissions requires explicit confirmation after reviewing those permissions.

A **standing manager** is an enabled human in the shared profile's admitted issuer set with all three of `admin_roles:write`, `admin_role_bindings:write` and `admin_roles:escalate` in their resolved grants. Count stable actor IDs, not role labels, distributed powers, service actors or static tokens. Preserve the last standing manager in every mode for a human-enabled profile, and require one on entry to or startup in enforce. Zero before the first handoff is valid in off or shadow. A deliberately adopted static-only profile has no human quorum, can enforce with working break-glass, and may retire stale human bindings. Starting a single static-only replica cannot change the shared profile or waive the guard. A manager without read grants can create a recovery role with the missing reads and bind it to their own actor using the creation result and the session's actor ID and etag. This grants no read by implication.

### 5. Break-glass and the admission profile

A verified static bearer, such as one configured through `CC_LB_ADMIN_TOKEN`, has every permission known to its binary. It bypasses ordinary grants and mode, but not route coverage, the profile or epoch fence, policy invariants or audit. It has no actor row, binding or default. Bootstrap by authenticating the intended human, then using break-glass to bind adopted Admin explicitly to that actor. There is no first-user promotion. Use a trusted bearer-only path without a second Access credential. Repair a manager binding without lowering mode if possible.

All serving admin replicas sharing the authoritative RBAC database must load the same nonempty effective provider profile after overrides. Match the loaded fingerprint to the stored fingerprint before admin readiness, on each new admin authorization and again under the policy write lock. Equality requires two non-null values. Only initial startup and deployment profile replacement record the fingerprint. Proxy-only replicas do not claim it. On readiness mismatch, report the database's stored fingerprint and settings etag; restore the matching config or drain and perform deployment-only replacement with those preconditions. Login or restart does not adopt a new profile.

The fingerprint is lowercase hex SHA-256 of the RFC 8785 canonical UTF-8 JSON bytes of `["cc-lb-admin-admission-v1", providers]`. Each provider is `[id, kind, credential_header, issuer, audiences, token_selector]`:

- Sort providers by ID and sort and deduplicate audiences, comparing UTF-8 bytes.
- Use `cloudflare_access` or `static_token` for `kind`. Lowercase header names in ASCII; the static header is `authorization`.
- Use the exact issuer string the verifier compares. Cloudflare strips trailing `/`; do not otherwise normalize the URL.
- Use `null` for an inapplicable issuer or selector and `[]` for inapplicable audiences. Use the exact configured token reference as the selector, not a resolved path or environment value. Never hash or log token values.

Matching fingerprints prove config agreement, not IdP admission, ingress reachability or secret rotation. Drain replicas still holding an old bearer. Reject multiple static-token providers in one profile: they consume the same bearer input and cause rejection or ambiguity under the existing arbitration rules.

Admission providers, credentials, ingress and the authoritative RBAC DB target are deployment-owned. In every mode, the ordinary config editor refuses to publish changes to admin admission or that DB target, including `[admin.auth]` edits masked by environment overrides. Neither `config:update` nor a self-lockout confirmation overrides this. Files apply at restart; `CC_LB_ADMIN_AUTH_PROVIDERS_JSON` replaces the TOML list.

To replace a fingerprint after initialization, drain the old admin surface and validate the intended effective profile. Use a deployment-only operation, not an admin HTTP route, to replace the fingerprint under the policy lock and settings CAS. Audit that write and check enforce readiness against the intended profile. Replacement does not change mode.

- To retain enforce with a human-enabled profile, preflight a real credential through the intended authenticator on an isolated path that does not serve admin requests under a mismatched fingerprint. Tie the verified identity to that exact proposed fingerprint. Under the lock and CAS, recheck that the same actor is an enabled standing manager. A DB issuer match does not prove that the actor can authenticate with new audiences. If no manager passes, do not adopt the proposed human-enabled profile in enforce.
- When relying on break-glass, including static-only adoption or temporary recovery, preflight actual bearer-only authentication yielding exactly one verified `BreakGlass` through the intended chain. Provider construction and a configured selector do not prove this. Authenticate outside the DB lock; persist neither the credential nor a token-readiness flag. Confirm the working path on the isolated replacement surface before relying on it.
- Prefer a pre-enrolled manager verified under the intended profile. If no such successor is available, use the same isolated procedure for planned and emergency changes, even if the old issuer still works: drain ordinary ingress, admin replicas and streams; adopt a compatible token-only recovery profile on the same DB; use verified break-glass to lower mode to shadow; adopt the new human profile with tested temporary break-glass; enroll and bind the successor, verify access, and re-enter enforce before reopening ingress. Off and shadow reopen ordinary routes on every still-serving admin replica. Any temporary overlap uses one shared profile with compatible credential locations, not different issuers on the same header. Before withdrawing the last token, verify the successor under the intended token-free profile.

#### Deployment procedure

1. Run `cc-lb admin-profile show --config PATH` with the intended deployment environment. It reports the loaded and stored fingerprints, settings etag, and mode.
2. Drain ordinary admin ingress, admin replicas, and streams. Run `cc-lb admin-profile replace --config PATH --expected-fingerprint HEX --expected-settings-etag N` with the **stored** fingerprint and settings etag. To keep a human-enabled profile in enforce, pass `--preflight-access-jwt-file PATH` for a standing manager. If Access providers use different headers, select one with `--preflight-access-provider ID`. For static-only adoption or recovery that relies on break-glass, pass `--preflight-bearer-file PATH`. Put the raw credential in a private file, never in a command-line argument.
3. If no successor can preflight, keep ordinary ingress drained. Adopt a token-only recovery profile, verify the bearer on an isolated listener, and lower the mode to shadow. Adopt the new human profile with tested temporary break-glass, enroll and bind the successor, verify their access, and return to enforce before reopening ingress. Verify the successor against the intended token-free profile before removing the last bearer.

For bearer rotation, leave `token_env` unchanged. Rotate its value and restart one isolated replica. If no policy write intervenes, both replicas report the same fingerprint and settings etag, but each accepts only the bearer it loaded. Do not run `replace`; drain or restart every replica that still holds the old value.

### 6. Release staging, Apply and rollback

1. **Initialize and stage.** One forward-only migration per engine creates the schema and singleton in the ordinary migration transaction. Do not raise its timeout or disable foreign keys. An idempotent Rust reconciler runs after migration and before admin readiness. At epoch zero, record the validated profile and seed both adopted built-ins without creating actors or assignments. A missing profile or built-in after initialization is an error, not a reseed. Only a higher compiled `catalog_epoch` can replace or clear pending proposals. Advance the compiled epoch for changes to the catalog, write semantics or built-in proposals. Build each pending list by retaining stored spellings whose resolved grants remain in the release definition and adding release names not represented by those spellings. Show all exclusions, including unresolved names, as removals. A pure equivalent rename does not stage a proposal.
2. **Review and Apply.** Pure additions and removals both wait for Apply. Check the reviewed role etag and proposal identity and epoch, validate the full pending list and projected post-state under the lock, then adopt exactly that list, clear the proposal and audit in one commit. All live bindings reference the role ID only. They resolve the old adopted list until commit, and the new list after commit regardless of when they were created. A bind serialized after Apply must use and authorize the new adopted list; refresh stale reviews.
3. **Evolve permissions.** Keep permission IDs and operation/data boundaries stable. An equivalent rename can compile an append-only, cycle-checked old-to-new alias; retain ancestors for transitive resolution. Do not expand splits automatically or use a `narrow` flag. For example, `upstreams:probe` does not imply `upstreams:probe_stored`. Use Apply or custom Save for ordinary grant changes; fix or withdraw an unsafe endpoint for all callers. Reads drop unresolved names. Reject unknown or retired client input and require writers to understand the entire destination. A fully understood internal alias is valid; neither Apply nor Save rewrites an unchanged grant's stored spelling. A compatible writer may remove an unresolved entry explicitly, never as a side effect of writing back a filtered list.
4. **Recover or roll back.** Failed transactions leave proposals and adopted policy unchanged. A binary downgrade does not rewrite the DB, invent an older permission bundle, or automatically lower the mode. A read-compatible RBAC binary respects the profile fence and resolves only adopted names it recognizes. An older binary cannot write at a newer DB epoch, including startup, first enrollment and break-glass. Restore a compatible writer for recovery. Restore a retained custom before-list from audit as a fresh guarded edit; recreate a deleted role and bind it afresh. Correct a built-in with a new release proposal and Apply. No automatic Undo. Drain incompatible admin replicas before enforce; pre-RBAC binaries ignore the policy regardless of epoch. Lowering the mode deliberately is recovery, not a security-preserving rollback.

### 7. Access UI

The first assignment picker offers Viewer, Admin or none. Warn when custom bindings mean that choice is only part of the actor's grants. The default role picker lists None and all live roles (built-in and custom); selecting a role with write, export, ★ higher-risk, or RBAC management permissions opens a confirmation dialog listing those permissions, and an active risky default shows a quiet status caption.

For role readers, show one pending Apply banner per changed built-in, with the release, exact additions and removals, ★ markings, release notes and the notice that adoption applies to everyone with the role. Explain why adopted Admin may lack a new action in enforce. Show one Apply button per role where authorized. No per-binding upgrade or stale-binding screen.

Show the current mode. An eligible human sees only the next forward step. Only verified break-glass sessions see downgrade actions, with an explicit warning that these reopen ordinary admin routes across the admin fleet.

### 8. Transactions, read path and audit

- **Serialize policy writes.** In PostgreSQL, begin, explicitly `SET TRANSACTION ISOLATION LEVEL READ COMMITTED`, then `SELECT … FROM rbac_settings WHERE id=1 FOR UPDATE`. Read authority, exact targets and manager counts in fresh statements after acquiring the lock; do not bundle the count into the lock query. In SQLite, use `BEGIN IMMEDIATE` before those reads; no `FOR UPDATE` or deferred write upgrade. Every policy writer uses this boundary, including enrollment, deployment profile replacement and release staging. No additional per-role lock, network or config file I/O inside it.
- **Check CAS and fences.** Under the lock, match the loaded profile and compiled catalog epoch. Startup may seed the fingerprint on first initialization and later advance the epoch, never lower it. Profile replacement instead matches the expected old fingerprint and settings etag and uses a current writer. Match `expected_etag` on the object or actor binding set and the reviewed role etag on bind or default role selection. Apply checks proposal provenance; mode transitions check the source mode. Validate the projected post-state before commit. Bump changed etags, including on pending proposals and profile replacement. Missing preconditions return `428`; stale intent returns `409` with authorized refresh metadata only, not unrelated role data. Enforce uniqueness on creation. Concurrent first-sight requests re-read under the lock; only the insert winner can assign the default. Older read-compatible replicas leave unseen actors unenrolled.
- **Read the primary.** Use one primary statement for settings and the profile fence, identity status, and live bindings through live roles to adopted permissions. Join permission rows through the live role, not directly from the binding. Resolve aliases and the union in request-local memory. No process TTL, lagging replica read, routing generation or `NOTIFY`. Break-glass needs a settings-only read to check the profile. New authorizations after commit see the change; already authorized requests and streams continue. Mutations still recheck under the lock.
- **Audit policy changes atomically.** Commit successful policy writes with a local `audit_log_v1` row, including enrollment and default, release staging and deployment profile changes. Record actor authority, subject and kind or the deployment system actor, stable targets, before/after or exact delta, provenance, and binding source where relevant. Log a role delta once; authorized assignment reads expose surviving grant paths. Real denials use `authz_denied`; ordinary requests allowed by shadow despite a missing grant use `shadow_would_deny`. Both are best-effort; audit failure changes neither decision. Keep sensitive-route auditing for break-glass. Do not record bodies, credentials or unfiltered claims.

## Consequences

- Existing and newly assigned Admin holders may get `403` on a new route until Apply or a separate explicit grant. Elective removals also wait for Apply. Use distinct custom roles for different adoption cohorts.
- Grants are additive. Removing a role permission or binding removes one path; check surviving assignments when revoking an actor's access.
- Local manager state is not live IdP proof. Explicitly offboard old subjects, verify successors, and keep a tested deployment recovery path. A shared bearer identifies its provider rather than the person who used it. A bad ingress configuration or rollout can still prevent recovery.
- Off and shadow intentionally do not enforce ordinary grants. Revocation and mode changes affect new authorization decisions, not requests or streams already admitted.
- Older binaries can lose operations, reject policy writes or fail to start on an incompatible schema. Audit history is retention-bound, and manual restoration may require adapting retired names.

## Alternatives considered

| Alternative | Reason rejected |
|---|---|
| Pin a revision per binding | Adds mixed cohorts, stale-binding upgrades and old-generation regrants. One adopted list satisfies grant retention; different cohorts can use distinct roles. |
| Float human Admin with the binary | Silently grants new actions and ★ to existing holders. Only the verified emergency bearer has every grant known to the binary. |
| Adopt built-in changes in place as mainstream managed policies do | Vendor precedent does not provide operator consent. Pure additions and automatic `narrow` changes also alter policy without Apply. |
| Save a custom edit for new holders only, keep history, or undelete old assignments | Weakens revocation and can revive a stale grant. All-holder Save, retained audit and explicit fresh edits suffice. |
| Store `expands_to` or the permission catalog in SQL, or clamp Viewer to an old generation | A new DB mapping can change the meaning of an action for older code. An old generation can regrant a removed action. Preserve adopted rows and use binary-only equivalent aliases. |
| Delegate `rbac_settings:update` or make escalate a bidirectional mode switch | Any downgrade reopens ordinary routes fleet-wide. The management triple can tighten enforcement without requiring a token after handoff; only verified break-glass can lower it. |
| Count service actors or configured tokens as standing managers, or store a fleet token bit | Neither replaces a human successor. A configured or locally loaded bearer does not prove that the intended deployment can use it. |

## Verification

Enforce is gated on the route splits, redactions, coverage, bootstrap and handoff, and mixed-version readiness above. Verify the following before enabling it:

- Compare the authenticated router inventory with the map, including new splits, inherited `HEAD` and the session exception. Confirm that missing mappings fail closed, ordinary mode decisions differ as specified, and RBAC reads and writes remain enforced in all modes. Exercise the rejected inline inputs and redacted payloads with both ordinary grants and break-glass.
- Exercise enrollment races, default role selection and deletion guard, atomic built-in replacement, denied full-destination edits, last-manager protection, stale and missing preconditions, and successful audit atomicity on PostgreSQL and SQLite. Confirm revocation and Apply are visible on the next primary read and leave already-authorized streams alone.
- Check canonical fingerprint agreement across replicas and rejection of mismatched profiles. Exercise a real intended-profile manager preflight, bearer-only preflight and isolated recovery handoff. Verify the intended token-free successor before retiring break-glass access.
- Check staging of additions, removals and combined rename-and-feature releases, alias-only releases, failed Apply, and older-binary read/write fences. Drain pre-RBAC and other incompatible admin replicas before enforce.
- Verify Access assignment warnings, default role risk confirmation dialogs, pending release deltas, and forward and downgrade controls with the corresponding identities.
