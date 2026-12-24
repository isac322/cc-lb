---
title: Federated proxy authentication
description: Issue short-lived proxy tokens from OIDC and Workload Identity Federation assertions via cc-lb-auth instead of static API keys.
slug: docs/operations/federation
---

`cc-lb` supports federated proxy authentication via RFC 7523 (`POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`, `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`). Clients exchange an external Identity Provider (IdP) JWT or OIDC ID token for a short-lived Ed25519-signed `cc-lb` bearer token instead of storing long-lived static API keys.

For the full CLI flags, Windows PowerShell setup, TOML bootstrap schema, and copy-paste agent templates, see the repository [federation guide](https://github.com/isac322/cc-lb/blob/master/docs/federation.md).

## When to use federation vs. static proxy keys

- **Direct proxy-header federation (`proxy_header` Zero-CLI mode)**: Workstations behind an identity-aware reverse proxy (such as Cloudflare Access / WARP or Google IAP) where the trusted edge injects a signed JWT header (`cf-access-jwt-assertion`, `x-goog-iap-jwt-assertion`) on every request, removing the need for `cc-lb-auth` or static keys.
- **Token-exchange federation (`POST /v1/oauth/token` + `cc-lb-auth`)**: Developer laptops (Cloudflare Access, Google Workspace, Okta, Entra ID) and OIDC workloads (GitHub Actions, Kubernetes) where MFA, device posture, JIT human provisioning, and fast principal revocation matter.
- **Static proxy keys (`/admin/v1/principals/{id}/keys`)**: Environments without an OIDC issuer or when following the [minimal quickstart](/docs/getting-started/install/).

## Server setup

1. Open `/federation` in the Admin Web UI and choose **Automated setup** (`?tab=setup`) for a prompt that your coding agent runs, or for `curl` commands, or **Add by hand** (`?tab=manual`) for a form. The same page lists each identity provider with its rules, sign-ins and signing keys (you can also call `/admin/v1/federation/*` directly or seed `[federation]` in `cc-lb.toml`).
2. Register your OIDC **issuer** (`issuer_url`, `audiences`, explicit `jwks_uri` such as `/cdn-cgi/access/certs` for Cloudflare Access or `https://www.gstatic.com/iap/verify/public_key-jwk` for Google IAP, optional `proxy_header` when authenticating directly from an edge-injected IAP JWT header, and optional `fallback_subject_claim` such as `"common_name"` for machine service tokens that leave `sub` empty).
   - Tokens resolved via `fallback_subject_claim` match only `explicit_principal` rules with both `sub_exact` and `allow_fallback_subject: true` (never existing `sub_exact` rules, `jit_human`, or catch-all rules); upgrade every proxy and admin replica before configuring `fallback_subject_claim`.
   - Ensure the reverse proxy strips/overwrites any client-supplied `proxy_header` at the ingress edge so untrusted callers cannot spoof it.
   - Credential precedence is fail-closed: real `cclb_` / `sk-cclb-` keys and compact JWTs authenticate normally without falling back to `proxy_header`, whereas missing credentials or non-managed placeholder keys (e.g. `"warp"`) use `proxy_header`.
3. Create a **mapping rule** selecting `jit_human` (auto-provisions human principals named after the email claim by default—configurable via `jit_template.name_source` and optional `name_prefix`, with an automatic suffix only on active-name collisions; during rolling upgrades, upgrade all admin replicas before configuring a non-default `name_source`—and copies default models/limits) or `explicit_principal`, claim filters (`sub_exact`, `sub_prefix`, `email`, `email_domain`, `groups_any`, `audiences_any`, `exact_claims`), and `token_ttl_secs` (1–3600).
   - Claims matching `email` or `email_domain` require `email_verified == true` unless `allow_unverified_email` is explicitly enabled on the rule (required for Cloudflare Access application JWTs when matching by email).
   - `audiences_any` requires at least one listed value in the verified token's `aud`, whether it is a string or an array. Every entry must be listed on the issuer. An empty list adds no restriction.
   - During rolling upgrades, upgrade all proxy and admin replicas before creating or editing rules with `audiences_any`. Older replicas match without the audience restriction, and older admin replicas can drop it on `PATCH`. Before downgrading, disable affected rules or replace their audience filters with restrictions the older version supports.
4. On a fresh deployment, the first active Ed25519 signing key is minted on demand during the first exchange or proactively via `POST /admin/v1/federation/signing-keys/rotate`.
5. Optional: under **In Connect** on the provider (`/admin/v1/federation/connect` in the API), choose **Default**, **Offered** or **Hidden** to set which sign-in Connect starts with and lists. It does not affect who can sign in.
6. Open **Connect** (`/connect`), choose the coding tool, and use **Copy prompt** for a coding agent. **Options** selects **Federation**, the issuer and the auth mode, and switches to **Manual snippets** (no client helper when the issuer configures `proxy_header`, or `cc-lb-auth` otherwise).

### Rule selection

If an exchange supplies `federation_rule_id`, that rule must be enabled and match; no other rule is tried. Otherwise, including for `proxy_header`, the server discards broader matches and picks the single most specific matching rule. For example, a rule with an exact subject wins over a matching catch-all. The server denies access if no rule matches or if multiple equally specific or incomparable rules remain. Rule names affect display order only.

If an exchange audit records ambiguity, use the candidate IDs to find the overlapping rules. Make them strictly nested or disjoint, or send a hint with the exchange. See the [two-principal Kubernetes example](https://github.com/isac322/cc-lb/blob/master/docs/federation.md#one-serviceaccount-mapped-to-two-principals) for distinct projected audiences on one ServiceAccount.

## Direct proxy-header setup (Zero-CLI)

When an issuer configures `proxy_header` and traffic passes through the trusted IAP/WARP edge:

- **Clients need no `cc-lb-auth` binary**: Set explicit provider base URLs (`/anthropic`, `/openai/backend-api/codex`, `/gemini`, `/xai/v1`, `/muse/v1`) and a non-managed placeholder API key such as `"warp"`.
- **Upstream protection**: `cc-lb` automatically strips configured `proxy_header` values before forwarding requests upstream.

## Client setup (`cc-lb-auth`)

Prebuilt `cc-lb-auth` binaries and `SHA256SUMS.txt` are published alongside `cc-lb-v*` releases that ship federation support (`scripts/install-auth.sh` on macOS/Linux, `scripts/install-auth.ps1` on Windows), with `cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked` as source fallback.

Configure a regular config file that is not group- or world-writable (`0600` on Unix, or a root-owned `0444` Kubernetes ConfigMap mount) with **one** assertion source (`assertion_command`, `[profiles.default.oidc]`, or `assertion_file`). `cc-lb-auth` follows symlinks when reading `config.toml` and `assertion_file`, so Kubernetes projected ServiceAccount token, ConfigMap, and Secret mounts work directly. On Unix, `assertion_file` symlinks must be relative and stay inside the directory that contains the configured path; on Windows, the resolved target must stay inside it. The token cache refuses symlinks, and the `file-0600` keyring refuses a symlinked secret file on read and delete; a keyring write replaces the entry without following it.

- **Developer CLI**: Run `cc-lb-auth login` (for `oidc` profiles) and verify with `cc-lb-auth token >/dev/null && cc-lb-auth status` without printing raw tokens.
- **Coding agents**: Use each client's native credential helper so the short-lived token refreshes mid-session: Claude Code `apiKeyHelper`, Codex `[model_providers.<id>.auth]` (run through `/bin/sh -c`), oh-my-pi `!cc-lb-auth token`, and an OpenCode `http.request` plugin hook. Gemini CLI has no helper and reads the token once at launch, so use `cc-lb-auth token --force-refresh` per launch. `/connect` generates each configuration.
- **Kubernetes / GKE workloads**: Point `assertion_file` at a projected ServiceAccount token and mount the config from a ConfigMap. Inside the cluster, `allow_insecure_http = true` also permits plain `http://` from `proxy_url` to a Kubernetes Service name (`<service>.<namespace>.svc[.cluster.local]`). The check trusts cluster DNS, so the bearer token crosses the pod network unencrypted and an `ExternalName` Service can send it off-cluster. See the [federation guide](https://github.com/isac322/cc-lb/blob/master/docs/federation.md#kubernetes-and-gke-workloads).
