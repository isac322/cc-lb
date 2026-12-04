# Federated Proxy Authentication (OIDC / WIF)

`cc-lb` supports short-lived proxy authentication via RFC 7523 (`POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`, `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`). Clients exchange an external Identity Provider (IdP) JWT or OIDC ID token for a short-lived Ed25519-signed `cc-lb` bearer token instead of storing long-lived static API keys.

For architecture and security invariants, see [ADR 0016](./adr/0016-federated-proxy-authentication-and-minimal-auth-cli.md).

---

## 1. Prepare your IdP values

Choose an IdP and gather its issuer and audience settings before registering it in `cc-lb`:

| IdP | `issuer_url` | `jwks_uri` override | `audiences` | Typical client mode |
|---|---|---|---|---|
| **Cloudflare Access** | `https://<team>.cloudflareaccess.com` | `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs` | Access Application Audience (`AUD`) tag | `assertion_command` (`cloudflared`) |
| **Google Workspace** | `https://accounts.google.com` | Discovery (none) | Desktop/Native OAuth client ID | `oidc` (`cc-lb-auth login`) |
| **Okta** | `https://<tenant>.okta.com/oauth2/default` | Discovery (none) | Native OIDC app client ID / API audience | `oidc` (`cc-lb-auth login`) |
| **Microsoft Entra ID** | `https://login.microsoftonline.com/<tenant-id>/v2.0` | Discovery (none) | App registration client ID (public client enabled) | `oidc` (`cc-lb-auth login`) |
| **GitHub Actions (WIF)** | `https://token.actions.githubusercontent.com` | Discovery (none) | Your `cc-lb` audience string (e.g. proxy URL) | `assertion_file` / direct RFC 7523 POST |
| **Kubernetes / GCP / AWS** | Cluster or cloud OIDC issuer URL | Discovery or `inline_jwks` | Projected audience string | `assertion_file` |

Notes:
- For interactive OIDC (`oidc` profiles), create a **Public / Native Desktop client** with PKCE loopback redirect (`http://127.0.0.1`) or RFC 8628 Device Authorization enabled.
- External identity uniqueness is keyed by `(issuer_url, sub)`. Claims matching `email` or `email_domain` require `email_verified == true` unless `allow_unverified_email = true` is explicitly set on the rule.
- Public signing certificates from the IdP are fetched dynamically via OIDC Discovery (`jwks_uri`) or explicit `jwks_uri` / `inline_jwks`, and `cc-lb`'s Ed25519 token-signing keys are managed automatically on startup and via key rotation.

---

## 2. Configure `cc-lb` (Admin setup)

You can configure issuers and mapping rules through the Admin Web `/federation` page, the Admin REST API, or `cc-lb.toml` bootstrap seeding.

### Option A: Admin Web (`/federation`)

1. Open **Federation** in the Admin Web UI and click **Add issuer**.
2. Enter the IdP `name`, `issuer_url`, `audiences` (and `jwks_uri` for Cloudflare Access).
3. Click **Add rule**, choose `jit_human` (auto-provisions human principals on first exchange) or `explicit_principal` (binds to an existing principal), configure claim filters (for example `email_domain` or `groups_any`), and set `token_ttl_secs` (1–3600, default `900`).
4. Use the **Client & agent setup** panel on the same page to copy an agent prompt or manual shell snippets pre-populated from your selected issuer and rule.

### Option B: Admin REST API (`curl`)

```bash
export ADMIN_URL="https://admin.example.com"
# Expects CC_LB_ADMIN_TOKEN in environment (do not print or commit secrets).

ISSUER_ID="$(
  curl -fsS -X POST "$ADMIN_URL/admin/v1/federation/issuers" \
    -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
    -H "content-type: application/json" \
    -d '{
      "name": "cloudflare-access",
      "issuer_url": "https://<team>.cloudflareaccess.com",
      "jwks_uri": "https://<team>.cloudflareaccess.com/cdn-cgi/access/certs",
      "audiences": ["<cloudflare-access-aud-tag>"],
      "enabled": true
    }' | jq -r .id
)"

curl -fsS -X POST "$ADMIN_URL/admin/v1/federation/rules" \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "content-type: application/json" \
  -d "{
    \"issuer_id\": \"$ISSUER_ID\",
    \"name\": \"eng-jit-human\",
    \"match_claims\": { \"email_domain\": \"example.com\" },
    \"mapping_mode\": \"jit_human\",
    \"jit_template\": {
      \"name_prefix\": \"fed-\",
      \"allowed_models\": [],
      \"allowed_upstreams\": [],
      \"default_limits\": []
    },
    \"token_ttl_secs\": 900,
    \"enabled\": true
  }"
```

### Option C: Declarative `cc-lb.toml` bootstrap

Bootstrap entries seed the database idempotently at startup. Admin Web/API updates take precedence on existing seeded records without re-enabling disabled entries.

```toml
[federation]
enabled = true

[[federation.issuers]]
name = "google-workspace"
issuer_url = "https://accounts.google.com"
audiences = ["<oauth-desktop-client-id>.apps.googleusercontent.com"]
enabled = true

[[federation.rules]]
issuer_id = "google-workspace"
name = "eng-jit-human"
mapping_mode = "jit_human"
token_ttl_secs = 900
enabled = true

[federation.rules.match_claims]
email_domain = "example.com"

[federation.rules.jit_template]
name_prefix = "fed-"
```

For loopback OIDC integration testing over `http://127.0.0.1`, set `allow_loopback_jwks_http = true` under `[federation]`.

---

## 3. Install `cc-lb-auth` on workstations

Prebuilt binaries with SHA-256 checksums (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-msvc`) are attached to each `cc-lb-v*` GitHub Release.

### macOS / Linux

Download the installer to a file, inspect if desired, then execute it:

```sh
tmp_installer="$(mktemp)"
curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 \
  https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh \
  -o "$tmp_installer"
sh "$tmp_installer"
rm -f "$tmp_installer"
cc-lb-auth --version
```

### Windows (PowerShell)

```powershell
$tmpInstaller = Join-Path $env:TEMP "cc-lb-install-auth.ps1"
Invoke-WebRequest -Uri "https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.ps1" -OutFile $tmpInstaller
& $tmpInstaller
Remove-Item $tmpInstaller -Force
cc-lb-auth --version
```

### Build from source (fallback)

```sh
cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked
```

---

## 4. Configure `~/.config/cc-lb-auth/config.toml`

`cc-lb-auth` refuses symlinks and group/world-writable config files (`chmod 600` required on Unix). Each profile must configure **exactly one** of `assertion_command`, `oidc`, or `assertion_file`.

Create the file with private permissions:

```sh
mkdir -p ~/.config/cc-lb-auth
umask 077
```

### Mode A: Cloudflare Access (`assertion_command`)

No `cc-lb-auth login` or OS keyring entry is needed because `cloudflared` supplies the short-lived assertion token:

```toml
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"
assertion_command = ["cloudflared", "access", "token", "-app=https://proxy.example.com"]
```

### Mode B: Standard OIDC browser SSO (`oidc`)

```toml
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"

[profiles.default.oidc]
issuer_url = "https://accounts.google.com"
client_id = "<oauth-desktop-client-id>.apps.googleusercontent.com"
```

Sign in once to store the OIDC refresh session in the OS keyring (`--device-code` is available for headless hosts; add `keyring_backend = "file-0600"` only on headless Linux systems without persistent kernel keyrings):

```sh
cc-lb-auth login
```

### Mode C: Workload token file (`assertion_file`)

```toml
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"
assertion_file = "/var/run/secrets/oidc/token"
```

Verify token issuance from any mode:

```sh
cc-lb-auth token --format json
cc-lb-auth status
```

---

## 5. Connect coding agents and clients

### Claude Code (`~/.claude/settings.json`)

```json
{
  "apiKeyHelper": "cc-lb-auth token",
  "env": {
    "ANTHROPIC_BASE_URL": "https://proxy.example.com"
  }
}
```

### oh-my-pi (`~/.omp/agent/models.yml`)

```yaml
providers:
  cc-lb:
    baseUrl: "https://proxy.example.com"
    apiKey: "!cc-lb-auth token"
    authHeader: true
```

### OpenCode, SDKs, and `curl`

Pass the short-lived token in `Authorization: Bearer $(cc-lb-auth token)`:

```bash
curl -sS https://proxy.example.com/v1/messages \
  -H "Authorization: Bearer $(cc-lb-auth token)" \
  -H "anthropic-version: 2023-06-01" \
  -H "content-type: application/json" \
  -d '{"model":"claude-sonnet-4-5-20250929","max_tokens":16,"messages":[{"role":"user","content":"ping"}]}'
```

---

## 6. Agent copy-paste prompts

You can generate context-aware prompts directly from Admin Web (`/federation` → **Client & agent setup**), or copy these templates directly into a coding agent.

### User onboarding prompt

```text
Configure my local workstation and coding agent(s) to authenticate against cc-lb using federated short-lived tokens (`cc-lb-auth`), without static API keys.

Context:
- Proxy base URL: `<your-cc-lb-proxy-url>`
- Auth mode: `<cloudflare_access | oidc | workload_file>`
- Issuer / app or client ID: `<value-from-admin>`

Steps:
1. Install `cc-lb-auth` by downloading `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (or `install-auth.ps1` on Windows) to a temporary file, verifying `cc-lb-auth --version`, and deleting the temporary installer.
2. Create `~/.config/cc-lb-auth/config.toml` with `0600` permissions on Unix using the selected assertion mode.
3. If using `oidc`, run `cc-lb-auth login` (or `--device-code` if headless); otherwise verify `cc-lb-auth token --format json` and `cc-lb-auth status` without printing raw tokens.
4. Merge client configuration (`~/.claude/settings.json` with `apiKeyHelper: "cc-lb-auth token"` and `env.ANTHROPIC_BASE_URL`, or `~/.omp/agent/models.yml` with `apiKey: "!cc-lb-auth token"` and `authHeader: true`) without clobbering existing settings.
5. Report changed files and verification status.
```

### Admin setup prompt

```text
Configure proxy federation on cc-lb via the Admin REST API without printing secrets.

Inputs (ask me if any value is missing before mutating state):
- Admin API URL: `<your-cc-lb-admin-url>` (auth via `$CC_LB_ADMIN_TOKEN`)
- IdP issuer URL, audiences, and optional JWKS URI override
- Claim matching criteria (`email_domain`, `groups_any`, `sub_prefix`, or `exact_claims`) and mapping mode (`jit_human` or `explicit_principal`)

Steps:
1. Inspect existing state (`GET /admin/v1/federation/issuers`, `/rules`, `/signing-keys`).
2. Create the issuer (`POST /admin/v1/federation/issuers`) and mapping rule (`POST /admin/v1/federation/rules`).
3. Verify the active signing key and rule state, then output the `proxy_url` and `User onboarding` config for teammates.
```

---

## 7. Troubleshooting

- **`refusing overly permissive file ... chmod 600 required`**: Fix permissions with `chmod 600 ~/.config/cc-lb-auth/config.toml`.
- **`refusing symlink at path ...`**: Write `~/.config/cc-lb-auth/config.toml` (and any `assertion_file`) as a regular file, not a symlink.
- **`proxy_url must use https://`**: Remote endpoints require HTTPS. Loopback testing (`127.0.0.1` / `localhost`) requires `allow_insecure_http = true` in the profile.
- **`invalid_grant` / `access_denied` on `POST /v1/oauth/token`**:
  - Verify the external token's `iss` and `aud` exactly match the issuer's `issuer_url` and `audiences`.
  - For Cloudflare Access, ensure `jwks_uri` points to `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs`.
  - For email/domain rules where the IdP omits `email_verified`, explicitly enable `allow_unverified_email` on the rule only if your IdP enforces email verification before token issuance.
- **Rotating Ed25519 signing keys without downtime**: Use **Rotate** on `/federation` (or `POST /admin/v1/federation/signing-keys/rotate`). The previous key moves to `verify_only` so existing tokens remain valid until expiry before you retire it.
