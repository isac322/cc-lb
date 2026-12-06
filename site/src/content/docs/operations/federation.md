---
title: Federated proxy authentication
description: Issue short-lived proxy tokens from OIDC and Workload Identity Federation assertions via cc-lb-auth instead of static API keys.
slug: docs/operations/federation
---

`cc-lb` supports federated proxy authentication via RFC 7523 (`POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`, `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`). Clients exchange an external Identity Provider (IdP) JWT or OIDC ID token for a short-lived Ed25519-signed `cc-lb` bearer token instead of storing long-lived static API keys.

For the full CLI flags, Windows PowerShell setup, TOML bootstrap schema, and copy-paste agent templates, see the repository [federation guide](https://github.com/isac322/cc-lb/blob/master/docs/federation.md).

## When to use federation vs. static proxy keys

- **Federated authentication (`POST /v1/oauth/token` + `cc-lb-auth`)**: Developer laptops (Cloudflare Access, Google Workspace, Okta, Entra ID) and OIDC workloads (GitHub Actions, Kubernetes) where MFA, device posture, JIT human provisioning, and fast principal revocation matter.
- **Static proxy keys (`/admin/v1/principals/{id}/keys`)**: Environments without an OIDC issuer or when following the [minimal quickstart](/docs/getting-started/install/).

## Server setup

1. Open `/federation` in the Admin Web UI — use the **Configuration** tab for manual management (`OIDC Issuers`, `Mapping Rules`, `External Identities`, `Signing Keys`) or switch to the **Automated setup** tab (`?tab=setup`) for generated AI-agent prompts and `curl` snippets (you can also call `/admin/v1/federation/*` directly or seed `[federation]` in `cc-lb.toml`).
2. Register your OIDC **issuer** (`issuer_url`, `audiences`, and for Cloudflare Access, explicit `jwks_uri` `/cdn-cgi/access/certs`).
3. Create a **mapping rule** selecting `jit_human` (auto-provisions human principals with template models/limits on first token exchange) or `explicit_principal`, claim filters (`sub_exact`, `sub_prefix`, `email`, `email_domain`, `groups_any`, `exact_claims`), and `token_ttl_secs` (1–3600).
   - Claims matching `email` or `email_domain` require `email_verified == true` unless `allow_unverified_email` is explicitly enabled on the rule (required for Cloudflare Access application JWTs when matching by email).
4. On a fresh deployment, the first active Ed25519 signing key is minted on demand during the first exchange or proactively via `POST /admin/v1/federation/signing-keys/rotate`.
5. Follow **User onboarding in Connect** (`/connect`) and select **Federation** to copy a pre-populated agent onboarding prompt or manual shell commands.

## Client setup (`cc-lb-auth`)

Prebuilt `cc-lb-auth` binaries and `SHA256SUMS.txt` are published alongside `cc-lb-v*` releases that ship federation support (`scripts/install-auth.sh` on macOS/Linux, `scripts/install-auth.ps1` on Windows), with `cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked` as source fallback.

Configure a private regular file (`0600` on Unix; symlinks are refused via `O_NOFOLLOW`) with **one** assertion source (`assertion_command`, `[profiles.default.oidc]`, or non-symlink `assertion_file`):

- **Developer CLI**: Run `cc-lb-auth login` (for `oidc` profiles) and verify with `cc-lb-auth token >/dev/null && cc-lb-auth status` without printing raw tokens.
- **Claude Code / oh-my-pi**: Configure `apiKeyHelper: "cc-lb-auth token"` + `ANTHROPIC_BASE_URL` or `!cc-lb-auth token` in provider settings.
