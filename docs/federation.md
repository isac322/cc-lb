# Federated Proxy Authentication (OIDC / WIF)

`cc-lb` supports short-lived proxy authentication via RFC 7523 (`POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`, `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer`). Clients exchange an external Identity Provider (IdP) JWT or OIDC ID token for a short-lived Ed25519-signed `cc-lb` bearer token (or authenticate transparently via an admin-configured `proxy_header`) instead of storing long-lived static API keys, and the resulting identity works across all proxied provider route families (`/v1/*`, `/anthropic/*`, `/openai/*`, `/gemini/*`, `/xai/*`, and `/muse/*` HTTP + WebSocket, plus Muse Code's root `/muse-code/*` routes).

For architecture and security invariants, see [ADR 0016](./adr/0016-federated-proxy-authentication-and-minimal-auth-cli.md).

---

## 1. Prepare your IdP values

Choose an IdP and gather its issuer and audience settings before registering it in `cc-lb`:

| IdP | `issuer_url` | `jwks_uri` override | `audiences` | Typical client mode |
|---|---|---|---|---|
| **Cloudflare Access** | `https://<team>.cloudflareaccess.com` | `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs` | Access Application Audience (`AUD`) tag | `proxy_header` (`cf-access-jwt-assertion` via WARP) or `assertion_command` (`cloudflared`) |
| **Google Workspace** | `https://accounts.google.com` | Discovery (none) | Desktop/Native OAuth client ID | `oidc` (`cc-lb-auth login`) |
| **Okta** | `https://<tenant>.okta.com/oauth2/default` | Discovery (none) | Native OIDC app client ID (matches ID token `aud` default) | `oidc` (`cc-lb-auth login`) |
| **Microsoft Entra ID** | `https://login.microsoftonline.com/<tenant-id>/v2.0` | Discovery (none) | App registration client ID (public client enabled) | `oidc` (`cc-lb-auth login`) |
| **GitHub Actions (WIF)** | `https://token.actions.githubusercontent.com` | Discovery (none) | Your `cc-lb` audience string (e.g. proxy URL) | `assertion_file` / direct RFC 7523 POST |
| **Kubernetes / GCP / AWS** | Cluster or cloud OIDC issuer URL | Discovery or `inline_jwks` | Projected audience string | `assertion_file` pointing at the projected ServiceAccount token |

Important notes:
- **Interactive OIDC (`oidc` profiles)**: Create a **Public / Native Desktop client** with PKCE loopback redirect (`http://127.0.0.1`) or RFC 8628 Device Authorization enabled. By default, `cc-lb-auth` exchanges the OIDC ID token (for Okta and similar providers, set `audiences` on `cc-lb` to that native app's client ID).
- **Identity key and verified email**: External identity uniqueness is keyed by `(issuer_url, sub)`. Claims matching `email` or `email_domain` require `email_verified == true` unless `allow_unverified_email = true` is explicitly set on the rule.
  - **Cloudflare Access tokens**: Standard Cloudflare Access application JWTs include `sub` and `email`, but omit `email_verified`. Either match on `sub_exact` / `sub_prefix` or explicitly set `allow_unverified_email = true` when your Cloudflare Access policy enforces verified identity upstream.
  - **Machine / Service Tokens with empty `sub` (`fallback_subject_claim`)**: Cloudflare Access Service Tokens (under a `Service Auth` / `non_identity` policy) emit JWTs with an empty `sub` and populate `common_name` (for example `<client-id>.access`). By default (`fallback_subject_claim = None`), `cc-lb` rejects empty `sub` claims fail-closed. Set `fallback_subject_claim = "common_name"` on the issuer (case-sensitive top-level string claim; reserved standard JWT/identity claims such as `sub`, `email`, `groups` are disallowed) to fall back only when `sub` is empty. Tokens resolved via `fallback_subject_claim` can only match `explicit_principal` rules that set both `sub_exact` and `allow_fallback_subject = true`; existing `sub_exact` rules (default `allow_fallback_subject = false`), `jit_human` rules, and prefix/catch-all rules never match fallback tokens, preventing collisions with primary `sub` values. During rolling upgrades, upgrade every proxy and admin replica before configuring `fallback_subject_claim` so older replicas do not reject those tokens or overwrite the field on `PATCH`.
- **Kubernetes projected ServiceAccount tokens**: Point `assertion_file` straight at the projected token path. Kubernetes publishes projected, ConfigMap, and Secret volume files through `AtomicWriter` symlinks (`token -> ..data/token`, `..data -> ..<timestamp>/`). `cc-lb-auth` follows those symlinks for its read-only inputs (`config.toml` and `assertion_file`) and rereads the assertion on every exchange, so kubelet token rotation is picked up without a restart. On Unix, `assertion_file` symlinks must be relative and stay inside the directory that contains the configured path, as Kubernetes mounts do. See [Kubernetes and GKE workloads](#kubernetes-and-gke-workloads).
- **Signing keys lifecycle**: Public IdP keys are fetched dynamically via OIDC Discovery (`jwks_uri`), explicit `jwks_uri`, or `inline_jwks`. On a clean `cc-lb` deployment, the first active Ed25519 token-signing key is minted automatically on demand during the first successful token exchange (or proactively via `POST /admin/v1/federation/signing-keys/rotate`).

---

## 2. Configure `cc-lb` (Admin setup)

You can configure issuers and mapping rules through the Admin Web `/federation` page, the Admin REST API, or `cc-lb.toml` bootstrap seeding.

### Option A: Admin Web (`/federation`)

1. Open **Federation** (`/federation`) in the Admin Web UI. The page lists your identity providers. Add one in either of two ways:
   - **Automated setup** (`?tab=setup`): choose the identity provider, fill in what only you know, and use **Copy setup prompt**. Your own coding agent then sets up the provider and creates the issuer and the first rule in `cc-lb`. It needs `CC_LB_ADMIN_TOKEN`, and a browser tool for providers that are set up in a web console. For `curl` instead, open **Commands instead of an agent**; the commands cover `cc-lb` only.
   - **Add by hand** (`?tab=manual`): choose the provider, then enter **Name**, **Issuer URL** (`issuer_url`) and **Accepted audiences** (`audiences`). **Technical details** holds the **Key address (JWKS URI)** (`jwks_uri`, needed for Cloudflare Access), **Proxy header** (`proxy_header`) and **Fallback subject claim** (`fallback_subject_claim`, for service tokens with an empty `sub`). The first rule sets the claim filters, the token lifetime (`token_ttl_secs`, 1–3600, default `900`), and whom a caller becomes: **Their own principal** (`jit_human`) creates a human principal at the first exchange, and **One shared principal** (`explicit_principal`) uses the existing principal in `target_principal_id`.
2. Select an identity provider to see its **Rules** and the **People and workloads that signed in** (`(authority, subject)` bindings), and to edit it. **Signing keys** is at the end of the same list. A principal shows its own bindings and the rules that lead to it on `/principals`, under **Keys and sign-in** → **Federated sign-in**.
   - **In Connect** decides what the Connect page does with a provider: **Default** (Connect starts with it; one provider at most, so choosing a new default turns the old one into an offered one), **Offered** (listed; the initial value) or **Hidden** (not listed). In the API it is one setting: `GET` and `PUT /admin/v1/federation/connect` with `default_issuer_id` (or `null`) and `hidden_issuer_ids`; a `PUT` replaces both and needs the current revision, in `If-Match` or as `expected_revision` in the body. Connect skips a default that is off or has no enabled rule and starts with the first usable provider instead. The choice is stored in the database, not in `cc-lb.toml`, and never affects who can sign in.
3. Open **Connect** (`/connect`) and choose the coding tool. The line under the tools says how it signs in. Under **Options** you choose **Federation**, the issuer and the auth mode. Then use **Copy prompt** for a coding agent, or follow the **Manual snippets**.

### Option B: Admin REST API (`curl`)

Example using Cloudflare Access matching on `sub_exact` (or add `"allow_unverified_email": true` explicitly when using `email_domain` with Access-enforced verified identity):

```bash
set -euo pipefail
export ADMIN_URL="https://admin.example.com"
export PROXY_URL="https://proxy.example.com"
# Expects CC_LB_ADMIN_TOKEN in environment (never echo secrets).

# Reuse an exact issuer_url match if present, refuse name collision across different issuer URLs,
# or create a new issuer (use PATCH /admin/v1/federation/issuers/<id> with If-Match W/"<rev>" to update).
TARGET_URL="https://<team>.cloudflareaccess.com"
TARGET_NAME="cloudflare-access"
existing_json="$(curl -fsS --globoff -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" "$ADMIN_URL/admin/v1/federation/issuers")"
ISSUER_ID="$(printf '%s\n' "$existing_json" | jq -r --arg url "$TARGET_URL" '.issuers[]? | select(.issuer_url == $url) | .id' | head -n 1)"
if [ -z "$ISSUER_ID" ]; then
  conflict_url="$(printf '%s\n' "$existing_json" | jq -r --arg name "$TARGET_NAME" --arg url "$TARGET_URL" '.issuers[]? | select(.name == $name and .issuer_url != $url) | .issuer_url' | head -n 1)"
  if [ -n "$conflict_url" ]; then
    echo "Issuer name $TARGET_NAME already points to $conflict_url" >&2
    exit 1
  fi
  create_resp="$(
    curl -fsS --globoff -X POST "$ADMIN_URL/admin/v1/federation/issuers" \
      -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
      -H "content-type: application/json" \
      -d '{
        "name": "cloudflare-access",
        "issuer_url": "https://<team>.cloudflareaccess.com",
        "jwks_uri": "https://<team>.cloudflareaccess.com/cdn-cgi/access/certs",
        "proxy_header": "cf-access-jwt-assertion",
        "audiences": ["<cloudflare-access-aud-tag>"],
        "enabled": true
      }'
  )"
  ISSUER_ID="$(printf '%s\n' "$create_resp" | jq -er .id)"
fi
if [ -z "$ISSUER_ID" ]; then
  echo "Failed to resolve ISSUER_ID" >&2
  exit 1
fi

curl -fsS --globoff -X POST "$ADMIN_URL/admin/v1/federation/rules" \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "content-type: application/json" \
  -d "{
    \"issuer_id\": \"$ISSUER_ID\",
    \"name\": \"cf-eng-jit\",
    \"match_claims\": {
      \"sub_exact\": \"<cloudflare-access-sub>\"
    },
    \"mapping_mode\": \"jit_human\",
    \"jit_template\": {
      \"name_source\": \"email\",
      \"allowed_models\": [],
      \"allowed_upstreams\": [],
      \"default_limits\": []
    },
    \"token_ttl_secs\": 900,
    \"enabled\": true
  }"

# Inspect signing keys (first key mints automatically on first token exchange).
curl -fsS --globoff -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  "$ADMIN_URL/admin/v1/federation/signing-keys" | jq
```

To intentionally rotate or pre-mint an active Ed25519 signing key in a separate step:

```bash
curl -fsS --globoff -X POST -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  "$ADMIN_URL/admin/v1/federation/signing-keys/rotate" | jq '{kid: .signing_key.kid, status: .signing_key.status}'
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
# name_source defaults to "email" (e.g. alice@example.com); set "email_local" or "sub" to override,
# and optional name_prefix (for example "warp-") to prepend a prefix.
# Storage automatically appends an 8-char suffix only when an active principal already holds that name.
# Upgrade all admin replicas before switching an existing deployment to a non-default name_source
# so older replicas do not overwrite the setting during a rule PATCH.
allowed_models = []
allowed_upstreams = []
```

For `explicit_principal` rules in `cc-lb.toml`, set `target_principal_name = "<existing-principal-name>"` (or `target_principal_id = "<uuid>"`). For loopback OIDC integration testing over `http://127.0.0.1`, set `allow_loopback_jwks_http = true` under `[federation]`.

### Option D: Direct reverse-proxy IAP header (`proxy_header`, Zero-CLI)

When an identity-aware reverse proxy (such as Cloudflare Access / WARP or Google IAP) already validates the caller session and injects a signed JWT header on every request, set optional `proxy_header` on the issuer (for example `"cf-access-jwt-assertion"` or `"x-goog-iap-jwt-assertion"`):

- **Fail-closed credential precedence**: If the request presents a real managed key (`cclb_` / `sk-cclb-`) or compact JWT, `cc-lb` validates that explicit credential and never falls back to `proxy_header`. Missing credentials or non-managed placeholder values (such as `"warp"`) authenticate directly from the configured `proxy_header` if present.
- **Warm bounded verification cache**: Verified tokens cache `(header_name, raw_token)` bounded to `4,096` entries until `exp` or any `federation_revision_fingerprint` change, while enforcing the principal's live `Active`/`Disabled` status on every request.
- **Upstream stripping & reserved names**: Every configured `proxy_header` is automatically stripped before upstream forwarding across all proxy paths; reserved auth/protocol headers (`authorization`, `x-api-key`, `x-goog-api-key`, `cookie`, `host`, etc.) cannot be configured.
- **Exchange-only isolation**: Issuers without `proxy_header` accept assertions only on `POST /v1/oauth/token` / `POST /anthropic/v1/oauth/token`.

### Rule selection

The issuer's `audiences` list is the trust gate. After verifying the assertion, `cc-lb` checks the issuer's enabled rules against the verified claims.

| Rule field | Match |
| --- | --- |
| `sub_exact` / `sub_prefix` | Exact subject or subject prefix. If both are set, both must match. |
| `email` / `email_domain` | Case-insensitive email or domain. Requires a verified email unless `allow_unverified_email` is enabled. |
| `groups_any` | The token must have at least one listed group. An empty list adds no restriction. |
| `audiences_any` | The token's `aud` must contain at least one listed audience, whether `aud` is a string or an array. Each value must be in the issuer's `audiences`. An empty list adds no restriction. |
| `exact_claims` | All listed claims must equal their configured scalar values. Use `audiences_any` for an array-valued `aud`. |
| `allow_fallback_subject` | Opt-in boolean (default `false`) permitting empty-`sub` tokens resolved via the issuer's `fallback_subject_claim`. Requires `mapping_mode = "explicit_principal"` and a non-empty `sub_exact`. |

`cc-lb` trims and deduplicates `audiences_any` and rejects blank entries. Remove or replace any rule references before removing an audience from the issuer.

**Rolling upgrades:** Upgrade every proxy and admin replica before creating or editing any rule with `audiences_any`. Older replicas ignore the field when matching, and an older admin replica can drop it on `PATCH`. Before downgrading, disable every rule that relies on `audiences_any`, or remove the field from each affected rule after replacing it with filters that preserve access on the older version.

For token exchange, an explicit `federation_rule_id` selects only that rule. It must belong to the issuer, be enabled, and match the assertion; otherwise the exchange is denied without trying another rule.

Without a hint (including every `proxy_header` request), `cc-lb` picks the single most specific matching rule. A rule is strictly narrower if every token it matches also matches the broader rule, and the reverse is not true. For example, an exact subject under a matching subject prefix wins over the prefix; a constrained rule wins over a catch-all. Name order is for display only.

If no rule matches, or if multiple rules remain after broader matches are removed, access is denied. Identical filters are ambiguous even when they map to the same principal. A token that carries both audiences can also match two incomparable rules that each list a different audience.

---

## 3. Install `cc-lb-auth` on workstations

Requires a `cc-lb` server build with federation support (`POST /v1/oauth/token`) and a `cc-lb-v*` release carrying prebuilt `cc-lb-auth-v*-SHA256SUMS.txt` assets. Note that `cc-lb-v2.2.1` and earlier releases predate federation and do not attach `cc-lb-auth` archives; use a newer release that ships `cc-lb-auth-v*-SHA256SUMS.txt` or build from source below.

### macOS / Linux

Download the installer to a temporary file, inspect if desired, run it (default install dir: `~/.local/bin`), and ensure `~/.local/bin` is on `PATH`:

```sh
tmp_installer="$(mktemp)"
curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 \
  https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh \
  -o "$tmp_installer"
sh "$tmp_installer"
rm -f "$tmp_installer"

export PATH="$HOME/.local/bin:$PATH"
"$HOME/.local/bin/cc-lb-auth" --version
```

### Windows (PowerShell)

Installs `cc-lb-auth.exe` into `$env:LOCALAPPDATA\cc-lb-auth\bin`:

```powershell
$tmpInstaller = Join-Path $env:TEMP "cc-lb-install-auth.ps1"
Invoke-WebRequest -Uri "https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.ps1" -OutFile $tmpInstaller
& $tmpInstaller
Remove-Item $tmpInstaller -Force

$binDir = Join-Path $env:LOCALAPPDATA "cc-lb-auth\bin"
$env:PATH = "$binDir;$env:PATH"
& (Join-Path $binDir "cc-lb-auth.exe") --version
```

### Build from source (fallback / pre-release)

```sh
cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked
cc-lb-auth --version
```

---

## 4. Configure `cc-lb-auth`

`cc-lb-auth` resolves its configuration from `--config`, `CC_LB_AUTH_CONFIG`, `$XDG_CONFIG_HOME/cc-lb-auth/config.toml`, or `$HOME/.config/cc-lb-auth/config.toml`. On Unix, the config must resolve to a regular file of at most 256 KiB, owned by the current user or by root (Kubernetes ConfigMap and Secret mounts are root-owned), and not group- or world-writable. Symlinks are followed for `config.toml` and `assertion_file` (at most 16 KiB) because both are only read. On Unix, `assertion_file` symlinks must be relative and resolve inside the directory that contains the configured path, as Kubernetes mounts do, so a replaced entry cannot redirect another readable file to the token endpoint. The lookup opens each step relative to an already opened directory without following links in the kernel, needs only search permission on directories on Linux and macOS, and restarts if a kubelet rotation removes a generation mid-lookup. On Windows, the resolved target must stay inside that directory, but this is checked by path before the open, and absolute link targets are allowed. Paths `cc-lb-auth` writes keep their protections: the token cache directory and files refuse symlinks (`O_NOFOLLOW`), and the `file-0600` keyring refuses a symlinked secret file on read and delete, while a write atomically replaces the directory entry without following it. Both require `0600` files in a `0700` directory owned by the current user. Each profile must configure **exactly one** of `assertion_command`, `oidc`, or `assertion_file`.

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

### Mode C: Workload token (`assertion_file` / `assertion_command`)

Point `assertion_file` at a file that your workload platform keeps fresh. Symlinks are followed, so Kubernetes projected ServiceAccount token mounts work as-is:

```toml
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"
assertion_file = "/var/run/secrets/oidc/token"
```

### Kubernetes and GKE workloads

Register the cluster's ServiceAccount issuer in `cc-lb` (for GKE, `https://container.googleapis.com/v1/projects/<project>/locations/<location>/clusters/<cluster>`) with an audience such as `cc-lb`. Then mount a projected token with that audience, the `cc-lb-auth` config from a ConfigMap, and a writable token cache:

```yaml
spec:
  containers:
    - name: agent
      env:
        - name: CC_LB_AUTH_CONFIG
          value: /etc/cc-lb-auth/config.toml
        - name: CC_LB_AUTH_CACHE_DIR
          value: /var/cache/cc-lb/auth
      volumeMounts:
        - { name: cc-lb-token, mountPath: /var/run/secrets/cc-lb, readOnly: true }
        - { name: cc-lb-auth, mountPath: /etc/cc-lb-auth, readOnly: true }
        - { name: cc-lb-cache, mountPath: /var/cache/cc-lb }
  volumes:
    - name: cc-lb-token
      projected:
        sources:
          - serviceAccountToken: { audience: cc-lb, expirationSeconds: 3600, path: token }
    - name: cc-lb-auth
      configMap:
        name: cc-lb-auth
        defaultMode: 0444
    - name: cc-lb-cache
      emptyDir: {}
```

```toml
# ConfigMap cc-lb-auth, key config.toml
default_profile = "k8s"

[profiles.k8s]
proxy_url = "http://cc-lb.llm-proxy.svc.cluster.local:8080"
allow_insecure_http = true
assertion_file = "/var/run/secrets/cc-lb/token"
```

`cc-lb-auth` creates `CC_LB_AUTH_CACHE_DIR` as a `0700` directory on first use, so point it at a subdirectory of the `emptyDir` rather than the mount itself. For Claude Code in the container, set `apiKeyHelper` to `cc-lb-auth token` and `ANTHROPIC_BASE_URL` to the same proxy URL.

`allow_insecure_http = true` permits `http://` for the cc-lb exchange endpoint (`proxy_url` and `token_endpoint`) only for loopback hosts and Kubernetes Service DNS names: `<service>.<namespace>.svc` or `<service>.<namespace>.svc.cluster.local`. Clusters with a custom DNS domain can use the `.svc` form, which the pod resolver's search path completes. OIDC issuer, authorization, device, and token endpoints receive refresh tokens and stay limited to loopback `http://`. IP addresses, external hostnames, and short names such as `http://cc-lb` stay rejected.

Plain HTTP sends the federation assertion and the short-lived `cc-lb` bearer token unencrypted across the pod network. Anyone who can observe that traffic (a compromised node, a misconfigured CNI, or a sidecar that logs requests) can replay the token until it expires. The check matches the name, not the resolved address: an `ExternalName` Service with an allowed name can point off-cluster, and the credentials then leave the cluster in plaintext. Use the opt-in only when you control the Services in that namespace and the cluster network is trusted or encrypted underneath (for example a service mesh with mTLS); otherwise terminate TLS on the Service and keep `https://`.

#### One ServiceAccount mapped to two principals

For workloads that share one ServiceAccount but need different cc-lb policies, project one token per audience. This Pod spec assumes a ServiceAccount named `agent` in namespace `workloads` and mounts each token into the container that uses it:

```yaml
spec:
  serviceAccountName: agent
  automountServiceAccountToken: false
  containers:
    - name: build
      image: example.com/build-agent:1
      volumeMounts:
        - { name: build-token, mountPath: /var/run/secrets/build, readOnly: true }
    - name: review
      image: example.com/review-agent:1
      volumeMounts:
        - { name: review-token, mountPath: /var/run/secrets/review, readOnly: true }
  volumes:
    - name: build-token
      projected:
        sources:
          - serviceAccountToken: { audience: cc-lb-build, expirationSeconds: 3600, path: token }
    - name: review-token
      projected:
        sources:
          - serviceAccountToken: { audience: cc-lb-review, expirationSeconds: 3600, path: token }
```

Upgrade every proxy and admin replica before creating or editing these rules. Older replicas match without `audiences_any`, and older admin replicas can drop it on `PATCH`. Disable both rules before downgrading unless you have removed `audiences_any` and replaced it with filters that keep the two principals separate on the older version.

Register both audiences on the same issuer and create two rules for existing principals:

```toml
[[federation.issuers]]
name = "cluster"
issuer_url = "https://<service-account-issuer>"
audiences = ["cc-lb-build", "cc-lb-review"]

[[federation.rules]]
name = "build"
issuer_id = "cluster"
mapping_mode = "explicit_principal"
target_principal_name = "build"
[federation.rules.match_claims]
sub_exact = "system:serviceaccount:workloads:agent"
audiences_any = ["cc-lb-build"]

[[federation.rules]]
name = "review"
issuer_id = "cluster"
mapping_mode = "explicit_principal"
target_principal_name = "review"
[federation.rules.match_claims]
sub_exact = "system:serviceaccount:workloads:agent"
audiences_any = ["cc-lb-review"]
```

Set each container's `assertion_file` to its mounted `token` file. No `federation_rule_id` is needed: each projected token has one audience. Audience filters distinguish issued tokens; they do not isolate workloads that can obtain each other's tokens or mint both audiences for this ServiceAccount. Use separate ServiceAccounts if you need that isolation. Both `build` and `review` list their targeting `explicit_principal` rule on `/principals` under **Keys and sign-in** → **Federated sign-in**.

### Write config safely (preserving existing profiles)

`cc-lb-auth` requires the subcommand (`login`, `token`, `status`) **before** `--config` and `--profile` flags (`cc-lb-auth <subcommand> --config <path> --profile <name>`).

- **macOS / Linux** (preserves existing files and directory permissions, writes to a mode-`0600` staged temp file first, publishes atomically via exact-path POSIX `link`, and separates publication failures from existing destinations):

```sh
bin="$(command -v cc-lb-auth || echo "$HOME/.local/bin/cc-lb-auth")"
cfg="$HOME/.config/cc-lb-auth/config.toml"
case "$cfg" in -*) cfg="./$cfg" ;; esac
cfg_dir="$(dirname "$cfg")"
publish_atomic() {
  if command -v link >/dev/null 2>&1; then
    link "$1" "$2" 2>/dev/null
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os, sys; os.link(sys.argv[1], sys.argv[2])' "$1" "$2" 2>/dev/null
  elif command -v perl >/dev/null 2>&1; then
    perl -e 'link($ARGV[0], $ARGV[1]) or exit 1' "$1" "$2"
  else
    return 127
  fi
}
if [ -L "$cfg" ] || { [ -e "$cfg" ] && [ ! -f "$cfg" ]; }; then
  echo "Refusing symlink or non-regular path at $cfg" >&2
  exit 1
fi
if [ -e "$cfg" ]; then
  echo "Existing $cfg preserved — merge a unique [profiles.<name>] section manually, then verify with: $bin token --config \"$cfg\" --profile <name> >/dev/null && $bin status --config \"$cfg\" --profile <name>"
else
  if [ ! -d "$cfg_dir" ]; then
    (umask 077 && mkdir -p "$cfg_dir")
  fi
  tmp_cfg="$(umask 077 && mktemp "$cfg_dir/.config.toml.XXXXXX")"
  if (cat > "$tmp_cfg" <<'EOF'
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"
assertion_command = ["cloudflared", "access", "token", "-app=https://proxy.example.com"]
EOF
  ); then
    chmod 600 "$tmp_cfg"
    if publish_atomic "$tmp_cfg" "$cfg"; then
      rm -f "$tmp_cfg"
      "$bin" token --config "$cfg" --profile default >/dev/null && "$bin" status --config "$cfg" --profile default
    else
      rc=$?
      rm -f "$tmp_cfg"
      if [ -L "$cfg" ] || { [ -e "$cfg" ] && [ ! -f "$cfg" ]; }; then
        echo "Refusing symlink or non-regular path at $cfg" >&2
        exit 1
      elif [ -e "$cfg" ]; then
        echo "Existing $cfg preserved — skipped overwrite and verification."
      else
        echo "Failed to publish $cfg (exit $rc)" >&2
        exit 1
      fi
    fi
  else
    rm -f "$tmp_cfg"
    echo "Failed to stage $cfg" >&2
    exit 1
  fi
fi
```

- **Windows (PowerShell)** (`Get-Command` finds PATH/Cargo installs first; stages & flushes to a temp file before atomic `[IO.File]::Move`, preserving existing files and suppressing bearer stdout):

```powershell
$cmd = Get-Command cc-lb-auth -ErrorAction SilentlyContinue
$bin = if ($cmd) { $cmd.Source } else { Join-Path $env:LOCALAPPDATA "cc-lb-auth\bin\cc-lb-auth.exe" }
if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) { throw "cc-lb-auth binary not found on PATH or at $bin" }

$cfgDir = Join-Path $env:USERPROFILE ".config\cc-lb-auth"
$cfgPath = Join-Path $cfgDir "config.toml"
if ((Test-Path -LiteralPath $cfgPath) -and (((Get-Item -LiteralPath $cfgPath).Attributes -band [IO.FileAttributes]::ReparsePoint) -or (Test-Path -LiteralPath $cfgPath -PathType Container))) {
  throw "Refusing reparse point / symlink or directory at $cfgPath"
}
if (-not (Test-Path -LiteralPath $cfgDir)) { New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null }
$tmpCfg = Join-Path $cfgDir ([IO.Path]::GetRandomFileName())
$bytes = [Text.UTF8Encoding]::new($false).GetBytes(@'
default_profile = "default"

[profiles.default]
proxy_url = "https://proxy.example.com"
assertion_command = ["cloudflared", "access", "token", "-app=https://proxy.example.com"]
'@)
$created = $false
try {
  $fs = [IO.File]::Open($tmpCfg, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
  try {
    $fs.Write($bytes, 0, $bytes.Length)
    $fs.Flush($true)
  } finally {
    $fs.Dispose()
  }
  try {
    [IO.File]::Move($tmpCfg, $cfgPath)
    $created = $true
  } catch [IO.IOException] {
    Write-Host "Existing $cfgPath preserved — merge a unique [profiles.<name>] section, then verify with: & `"$bin`" token --config `"$cfgPath`" --profile <name> | Out-Null; if (`$LASTEXITCODE -eq 0) { & `"$bin`" status --config `"$cfgPath`" --profile <name> }"
  }
} finally {
  Remove-Item -LiteralPath $tmpCfg -Force -ErrorAction SilentlyContinue
}
if ($created) {
  [Environment]::SetEnvironmentVariable("CC_LB_AUTH_CONFIG", $cfgPath, "User")
  $env:CC_LB_AUTH_CONFIG = $cfgPath
  & $bin token --config $cfgPath --profile default | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "cc-lb-auth token failed" }
  & $bin status --config $cfgPath --profile default
}
```

---

## 5. Connect coding agents and clients

### Claude Code

- **macOS / Linux (`~/.claude/settings.json`)**:

```json
{
  "apiKeyHelper": "cc-lb-auth token --config \"$HOME/.config/cc-lb-auth/config.toml\" --profile 'default'",
  "env": {
    "ANTHROPIC_BASE_URL": "https://proxy.example.com"
  }
}
```

- **Windows (`%USERPROFILE%\.claude\settings.json`)** (`cmd.exe` environment expansion and double quoting):

```json
{
  "apiKeyHelper": "cc-lb-auth token --config \"%USERPROFILE%\\.config\\cc-lb-auth\\config.toml\" --profile \"default\"",
  "env": {
    "ANTHROPIC_BASE_URL": "https://proxy.example.com"
  }
}
```

*(If `~/.local/bin` is not in the non-interactive shell `PATH`, put the full path to `cc-lb-auth`, and place the subcommand `token` before `--config` / `--profile`. Replace `default` or `--config` if you merged a named profile or custom config path.)*

### oh-my-pi (`~/.omp/agent/models.yml`)

oh-my-pi 19.4.0+ skips registering new custom providers that omit `models`. Either define `api` + `models`, or override an existing built-in provider:

```yaml
providers:
  cc-lb:
    api: "anthropic-messages"
    baseUrl: "https://proxy.example.com"
    apiKey: "!cc-lb-auth token --config \"$HOME/.config/cc-lb-auth/config.toml\" --profile 'default'"
    # On native Windows (oh-my-pi embedded Bash), use: apiKey: "!cc-lb-auth token --config \"${USERPROFILE:-$HOME}/.config/cc-lb-auth/config.toml\" --profile 'default'"
    authHeader: true
    models:
      - id: "claude-sonnet-4-5-20250929"
        name: "Claude Sonnet 4.5 (via cc-lb)"
        reasoning: true
        input: ["text", "image"]
        contextWindow: 200000
        maxTokens: 16384
```

### Codex CLI (`~/.codex/config.toml`)

Codex runs a provider `auth` command itself, sends its output as `Authorization: Bearer`, re-runs it every `refresh_interval_ms`, and re-runs it once on HTTP 401 (including before it reconnects the Responses WebSocket). `args` are passed without a shell, so use `/bin/sh -c` to expand `$HOME`. Do not combine `auth` with `env_key` or `experimental_bearer_token`.

```toml
model_provider = "cclb"

[model_providers.cclb]
name = "OpenAI"
base_url = "https://proxy.example.com/openai/backend-api/codex"
model_catalog_url = "https://proxy.example.com/openai/backend-api/codex/models"
wire_api = "responses"
supports_websockets = true

[model_providers.cclb.auth]
command = "/bin/sh"
args = ["-c", "cc-lb-auth token --config \"$HOME/.config/cc-lb-auth/config.toml\" --profile 'default'"]
timeout_ms = 15000
refresh_interval_ms = 60000

[model_providers.cclb.http_headers]
x-openai-actor-authorization = "cclb"
```

### Gemini CLI

Gemini CLI has no credential-helper setting. It reads `GEMINI_API_KEY` once at startup, so mint a fresh token for each launch and restart sessions that outlive the rule's `token_ttl_secs`. Set `security.auth.selectedType` to `gemini-api-key` in `~/.gemini/settings.json`; headless runs fail with `Invalid auth method selected.` without it.

```sh
gemini() {
  GOOGLE_GEMINI_BASE_URL='https://proxy.example.com/gemini' \
  GEMINI_API_KEY="$(cc-lb-auth token --force-refresh --config "$HOME/.config/cc-lb-auth/config.toml" --profile 'default')" \
  command gemini "$@"
}
```

### OpenCode 2.x

OpenCode has no credential-helper setting either: `{env:...}` and `{file:...}` are substituted when the config loads, and the background service keeps that value. Point the providers at cc-lb in `~/.config/opencode/opencode.json` without an `apiKey`:

```json
{
  "$schema": "https://opencode.ai/config.json",
  "providers": {
    "anthropic": { "settings": { "baseURL": "https://proxy.example.com/anthropic/v1" } },
    "openai": { "settings": { "baseURL": "https://proxy.example.com/openai/v1" } },
    "google": { "settings": { "baseURL": "https://proxy.example.com/gemini/v1beta" } },
    "xai": { "settings": { "baseURL": "https://proxy.example.com/xai/v1" } }
  }
}
```

Then add a global plugin at `~/.config/opencode/plugins/cc-lb-auth/index.ts` whose `http.request` hook runs the helper for every model request whose URL starts with a cc-lb provider route, so the token never goes to another destination. Admin Web `/connect` → **OpenCode** generates the plugin for the selected profile.

### SDKs

None of the official SDKs runs a shell command by itself, but each takes a callback that runs before every request. Wire `cc-lb-auth token` into it instead of reading a token once at startup: `api_key=<callable>` (OpenAI Python) or `apiKey: async () => ...` (OpenAI and Anthropic TypeScript), `credentials=` returning `AccessToken(token=..., expires_at=0)` (Anthropic Python), and a request hook that sets `x-goog-api-key` (Google Gen AI: `httpx_client` event hook in Python, `httpOptions.fetch` in TypeScript, with API version `v1beta`). Admin Web `/connect` → **SDK or curl** generates both languages.

### Muse Code (`settings.json`)

Muse Code reads `settings.json` from `$XDG_CONFIG_HOME/muse/`, which defaults to `~/.config/muse/`. It runs `bearer_command` itself, repeats it every `bearer_refresh_secs` seconds, and runs it again after an HTTP `401`. The command runs without a shell, so use `sh -c` to expand `$HOME`. Set `bearer_refresh_secs` below the federation rule's `token_ttl_secs`.

```json
{
  "schema_version": 1,
  "provider": "meta",
  "endpoint_transport": {
    "base_url": "https://proxy.example.com/muse/v1",
    "auth": "command",
    "bearer_command": ["sh", "-c", "cc-lb-auth token --config \"$HOME/.config/cc-lb-auth/config.toml\" --profile 'default'"],
    "bearer_refresh_secs": 300
  }
}
```

Muse Code also calls `/muse-code/*` at the origin root. If a reverse proxy in front of cc-lb filters paths, allow both `/muse/*` and `/muse-code/*`.

A federated token identifies the caller to cc-lb. It does not make another client eligible for a Muse Code subscription. Clients other than Muse Code need a `muse_api_key` upstream with a pay-as-you-go key.

### xAI (`/xai/*`) and `curl`

Pass the short-lived token in `Authorization: Bearer $(cc-lb-auth token --config "$HOME/.config/cc-lb-auth/config.toml" --profile 'default')` (or configure `proxy_header` mode with a placeholder key). The same credential or `proxy_header` authenticates Anthropic (`/anthropic/v1/*` / `/v1/*`), OpenAI (`/openai/v1/*`), Gemini (`/gemini/v1beta/*`), xAI (`/xai/v1/responses` HTTP+WS, `/xai/v1/chat/completions`, `/xai/v1/models`), and Muse (`/muse/v1/*`). Note that overriding oh-my-pi's built-in `xai-oauth` provider against `https://proxy.example.com/xai/v1` also requires `auth: "apiKey"` and `api: "openai-responses"`.

```bash
tok="$(cc-lb-auth token --config "$HOME/.config/cc-lb-auth/config.toml" --profile 'default')" && \
  curl -fsS --globoff https://proxy.example.com/v1/messages \
  -H "Authorization: Bearer $tok" \
  -H "anthropic-version: 2023-06-01" \
  -H "content-type: application/json" \
  -d '{"model":"claude-sonnet-4-5-20250929","max_tokens":16,"messages":[{"role":"user","content":"ping"}]}'
```

---

## 6. Agent copy-paste prompts

You can generate context-aware prompts directly from Admin Web (`/connect` with **Federated sign-in**), or copy these templates into a coding agent.

### User onboarding prompt

```text
Configure my local workstation and coding agent(s) to authenticate against cc-lb using federated short-lived tokens (`cc-lb-auth`), without static API keys.

Context:
- Proxy base URL: `<your-cc-lb-proxy-url>`
- Auth mode: `<cloudflare_access | oidc | workload_file>`
- Issuer / app or client ID: `<value-from-admin>`

Steps:
1. Ensure `cc-lb-auth` is installed and on `PATH` (download `install-auth.sh` / `install-auth.ps1` to a temporary file, or use `cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked` if no release attaches `cc-lb-auth-v*-SHA256SUMS.txt` yet), verify `--version`, and delete temporary installer files.
2. Write the selected profile to `~/.config/cc-lb-auth/config.toml` (`chmod 600` on Unix; `$env:USERPROFILE\.config\cc-lb-auth\config.toml` + `CC_LB_AUTH_CONFIG` on Windows), refusing symlinks and preserving any existing `[profiles.*]`.
3. If using `oidc`, run `cc-lb-auth login --config "$cfg" --profile <name>` (or `--device-code` if headless). Verify token exchange without printing any secret: run `cc-lb-auth token --config "$cfg" --profile <name> >/dev/null && cc-lb-auth status --config "$cfg" --profile <name>` (always put subcommand before flags; never pass `--format json` or echo raw tokens).
4. Merge client configuration without overwriting unrelated settings, using each client's native credential helper so the short-lived token refreshes during a session: `~/.claude/settings.json` with `apiKeyHelper: "cc-lb-auth token --config <cfg> --profile <name>"` and `env.ANTHROPIC_BASE_URL`; `~/.codex/config.toml` with `[model_providers.<id>.auth]` running `/bin/sh -c "cc-lb-auth token ..."`; or `~/.omp/agent/models.yml` with `apiKey: "!cc-lb-auth token --config <cfg> --profile <name>"`. Gemini CLI has no helper, so launch it with a fresh `cc-lb-auth token --force-refresh` value.
5. Report changed files and `cc-lb-auth status --config "$cfg" --profile <name>`.
```

### Admin setup prompt

```text
Configure proxy federation on cc-lb via the Admin REST API without printing secrets.

Inputs (ask me if any value is missing before mutating state):
- Admin API URL: `<your-cc-lb-admin-url>` (auth via `$CC_LB_ADMIN_TOKEN`)
- Proxy URL: `<your-cc-lb-proxy-url>` (for token exchange verification and user handoff)
- IdP issuer URL, audiences, and optional JWKS URI override
- Claim matching criteria (`email`, `email_domain`, `groups_any`, `audiences_any`, `sub_exact`, `sub_prefix`, or `exact_claims`, plus `allow_unverified_email: true` if needed for Cloudflare Access) and mapping mode (`jit_human` or `explicit_principal`). Every `audiences_any` entry must be listed on the issuer.

Steps:
1. Inspect existing state (`GET /admin/v1/federation/issuers`, `/rules`, `/signing-keys`). Note that on a fresh deployment the first active Ed25519 key is minted on demand on first token exchange or via explicit `POST /admin/v1/federation/signing-keys/rotate`.
2. Create the issuer (`POST /admin/v1/federation/issuers`) or update an existing issuer (`PATCH /admin/v1/federation/issuers/{id}` with `If-Match`), then create the mapping rule (`POST /admin/v1/federation/rules`).
3. Confirm an active signing key (rotate or perform a live `POST <proxy-url>/v1/oauth/token` check without echoing tokens), then share the `proxy_url` and `User onboarding` profile with teammates.
```

---

## 7. Troubleshooting

- **`refusing group/world-writable file` / `owned by uid ...`**: The config must not be group- or world-writable and must be owned by you or root. Fix it with `chmod 600 ~/.config/cc-lb-auth/config.toml` (or `defaultMode: 0444` on a ConfigMap volume).
- **`refusing non-regular file ...`**: `config.toml` and `assertion_file` must resolve to regular files; directories, FIFOs, and devices are rejected even behind a symlink.
- **`refusing symlink at ...` / `refusing non-directory or symlink at cache dir ...`**: The token cache directory and files, and the `file-0600` keyring secret file on read or delete, refuse symlinks. Point `--cache-dir` or `CC_LB_AUTH_CACHE_DIR` at a real `0700` directory.
- **`refusing assertion_file ...: ... outside ...`**: The assertion symlink chain leaves the directory that contains the configured path, or (on Unix) a link uses an absolute target. Point `assertion_file` at the file inside its mount, or replace the link with a relative one that stays in that directory.
- **`proxy_url must use https://`**: Remote endpoints require HTTPS. Set `allow_insecure_http = true` in the profile only for loopback testing (`127.0.0.1` / `localhost`) or an in-cluster Kubernetes Service name (`<service>.<namespace>.svc[.cluster.local]`).
- **`invalid_grant` / `access_denied` on `POST /v1/oauth/token`**:
  - Verify the external token's `iss` and `aud` match the issuer's `issuer_url` and `audiences` (Okta ID tokens use the native client ID as `aud`).
  - For Cloudflare Access, set `jwks_uri` to `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs`, and remember Cloudflare Access tokens omit `email_verified` (use `sub_exact`/`sub_prefix` or explicitly set `allow_unverified_email: true`).
  - If the exchange audit records ambiguous rule selection, inspect the candidate rule IDs and compare their filters. Remove duplicate rules or make overlapping filters strictly nested or disjoint. For exchange clients that intentionally use one matching rule, set `federation_rule_id`; direct `proxy_header` authentication does not accept a hint.
- **Rotating Ed25519 signing keys without downtime**: Use **Rotate** on `/federation` (or `POST /admin/v1/federation/signing-keys/rotate`). The previous key moves to `verify_only` so existing tokens remain valid until expiry before you retire it.
