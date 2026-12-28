// What the setup prompt says about each identity provider: the steps in the
// provider's own console, which come before the steps in cc-lb. Console
// wording follows the official pages listed in `docs`. Anything those pages do
// not confirm is phrased as something for the agent to look up.
import type { FederationMatchClaims } from '../../lib/api';
import type { AdminIdpPreset } from './setupGenerators';

const REDIRECT_PORT = 8400;
const REDIRECT_URI = `http://127.0.0.1:${REDIRECT_PORT}/callback`;

const UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The host of an account address, however it was pasted. */
export function accountHost(raw: string | undefined): string {
  return (
    (raw ?? '')
      .trim()
      .replace(/^https?:\/\//i, '')
      .replace(/[/?#].*$/, '')
      .toLowerCase()
      // Okta's admin console has its own address; tokens never come from it.
      .replace(/-admin(?=\.(okta|oktapreview|okta-emea)\.com$)/, '')
  );
}

/** The Entra tenant ID in an account or in an issuer URL, if it is there. */
export function entraTenantId(raw: string): string | null {
  const account = accountHost(raw);
  if (UUID_PATTERN.test(account)) return account;
  const [, tenant = ''] =
    /^https:\/\/login\.microsoftonline\.com\/([^/]+)/i.exec(raw.trim()) ?? [];
  return UUID_PATTERN.test(tenant) ? tenant.toLowerCase() : null;
}

/** The issuer URL that follows from the account, or null when it does not. */
export function accountIssuerUrl(
  preset: AdminIdpPreset,
  rawAccount: string | undefined,
): string | null {
  const account = accountHost(rawAccount);
  if (account && preset === 'okta') return `https://${account}/oauth2/default`;
  if (preset === 'entra_id' && UUID_PATTERN.test(account)) {
    return `https://login.microsoftonline.com/${account}/v2.0`;
  }
  return null;
}

export interface ConsoleStepsInput {
  preset: AdminIdpPreset;
  proxyUrl: string;
  /** Okta address, or Entra domain or tenant ID, as the operator typed it. */
  account: string;
  issuerUrl: string;
  /** False while `issuerUrl` is only the example of the preset. */
  issuerKnown: boolean;
  /** The operator gave the audience, so a matching client should exist. */
  hasAudience: boolean;
  /** Direct proxy-header sign-in, without a token exchange by the client. */
  proxyHeader: string | null;
  claims: FederationMatchClaims;
  /** Workloads sign in, not people. */
  workload: boolean;
}

export interface ConsoleSteps {
  steps: string[];
  docs: string[];
  /** Whether the steps happen on web pages. */
  browser: boolean;
}

const CLIENT_NAME = '`cc-lb`';

function reuseClient(what: string, hasAudience: boolean): string {
  return hasAudience
    ? `Find the ${what} whose ID is in \`audiences\` below. If it does not exist, stop and ask me. Change only what the next points require.`
    : `Look for an existing ${what} made for cc-lb and show it to me before you reuse it. Otherwise create a new one. Never repurpose a client that another product uses.`;
}

function googleSteps({ hasAudience, claims }: ConsoleStepsInput): ConsoleSteps {
  return {
    steps: [
      'Before anything else, tell me about this risk and ask whether to go on: Google documents the client secret of desktop clients as optional, but developers report that its token endpoint answers "client_secret is missing" without one. `cc-lb-auth` cannot send a client secret, so people may not be able to sign in after all of this.',
      'Open https://console.cloud.google.com/auth/clients. Ask me which Google Cloud project to use; do not create a project without asking.',
      'If Google Auth Platform is not configured yet, configure it. Under Audience, choose the user type "Internal" when the project belongs to our organization: then only its members can sign in. If "Internal" is not available, stop and ask me, because "External" lets any Google account reach the sign-in page.',
      reuseClient('OAuth client of the type "Desktop app"', hasAudience),
      `To create it: Clients > "Create client" > application type "Desktop app" > name ${CLIENT_NAME} > "Create". It needs no redirect address.`,
      'Copy only the client ID (it ends in `.apps.googleusercontent.com`) into `audiences`. Do not open, download or copy the client secret.',
      ...(claims.email_domain && !claims.exact_claims?.hd
        ? [
            `If the app is not "Internal", propose adding \`"exact_claims": {"hd": "${claims.email_domain}"}\` to the rule. Google sets \`hd\` only for accounts managed by that Workspace organization.`,
          ]
        : []),
    ],
    docs: [
      'https://developers.google.com/identity/protocols/oauth2/native-app',
      'https://support.google.com/cloud/answer/15549257',
      'https://support.google.com/cloud/answer/15549945',
      'https://developers.google.com/identity/openid-connect/openid-connect',
    ],
    browser: true,
  };
}

function oktaSteps({
  account,
  issuerUrl,
  hasAudience,
  claims,
}: ConsoleStepsInput): ConsoleSteps {
  const groups = Boolean(claims.groups_any?.length);
  return {
    steps: [
      `Open the Admin Console of ${account ? `\`${account}\`` : 'our Okta organization (ask me for its address)'}.`,
      `Decide which authorization server issues the tokens. \`${issuerUrl}\` is the custom server "default"; it exists only with API Access Management and is listed under Security > API. If it is missing, use the organization's own server, whose issuer is the plain Okta address without \`/oauth2/default\`. Use the choice consistently and put it into \`issuer_url\`.`,
      reuseClient('native OpenID Connect app integration', hasAudience),
      `To create it: Applications and Resources > Applications > "Create App Integration" > "Classic experience" (Okta Integrator Free Plan organizations do not show this choice) > "OIDC - OpenID Connect" > "Native Application" > name ${CLIENT_NAME}.`,
      `Grant types: Authorization Code and Refresh Token. Ask me whether people also sign in on machines without a browser; only then add Device Authorization. Client authentication: None, with PKCE required.`,
      `Sign-in redirect URI: \`${REDIRECT_URI}\`. The port is part of the match in Okta, so every \`cc-lb-auth\` profile needs \`redirect_port = ${REDIRECT_PORT}\` in its \`oidc\` table. Tell me this at the end.`,
      'Ask me who gets access: everyone, or selected groups. Do not decide it for me.',
      'With a custom authorization server, check on its "Access Policies" tab that a policy and rule allow this client, the grant types above and the scopes `openid`, `profile`, `email` and `offline_access`. Show me any change first.',
      ...(groups
        ? [
            'The rule matches groups, so the ID token must carry a `groups` claim. Custom server: its Claims tab, for the ID token and "Always". Organization server: the Sign On tab of the app, and every `cc-lb-auth` profile needs `"groups"` in its `scopes`. Follow the groups claim page below, and limit the filter to the groups in the rule.',
          ]
        : []),
      'Copy the client ID into `audiences`.',
    ],
    docs: [
      'https://help.okta.com/oie/en-us/content/topics/apps/apps_app_integration_wizard_oidc.htm',
      'https://developer.okta.com/docs/concepts/auth-servers/',
      'https://developer.okta.com/docs/guides/device-authorization-grant/main/',
      ...(groups
        ? [
            'https://developer.okta.com/docs/guides/customize-tokens-groups-claim/main/',
          ]
        : []),
    ],
    browser: true,
  };
}

function entraSteps({
  account,
  issuerUrl,
  hasAudience,
  claims,
}: ConsoleStepsInput): ConsoleSteps {
  const byEmail = Boolean(claims.email || claims.email_domain);
  const groups = Boolean(claims.groups_any?.length);
  return {
    steps: [
      `Open https://entra.microsoft.com and switch to ${account ? `the tenant \`${account}\`` : 'the right tenant; ask me which one if there are several'}.`,
      ...(issuerUrl.includes('<') || claims.exact_claims?.tid?.includes('<')
        ? [
            `Find the Directory (tenant) ID of ${account ? `\`${account}\`` : 'our tenant'} and confirm it with me. Put it in place of \`<tenant-id>\` everywhere below.`,
          ]
        : []),
      reuseClient('app registration', hasAudience),
      `To create it: Entra ID > App registrations > "New registration" > name ${CLIENT_NAME} > "Single tenant only" > "Register".`,
      `Add the redirect address \`${REDIRECT_URI}\` for the platform "Mobile and desktop applications". The form refuses http addresses with 127.0.0.1, so add it in the app manifest as a public client (mobile and desktop) redirect address. The attribute name depends on the manifest format; look it up in the manifest page below. Keep every existing entry.`,
      'Ask me whether people also sign in on machines without a browser. Only then set Authentication > "Allow public client flows" to "Yes".',
      ...(groups
        ? [
            'The rule matches groups: Token configuration > "Add groups claim". The claim holds group object IDs unless configured otherwise, so check that the values in the rule have the same form.',
          ]
        : []),
      ...(byEmail
        ? [
            'The rule matches email. Entra ID tokens carry no `email_verified` claim and Microsoft says never to use email for authorization. Tell me this and propose `"exact_claims": {"tid": "<tenant-id>"}` or groups instead. Keep email only if I insist; it then also needs `"allow_unverified_email": true`.',
          ]
        : []),
      'Copy the Application (client) ID from the Overview page into `audiences`. Do not create a client secret or certificate.',
    ],
    docs: [
      'https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app',
      'https://learn.microsoft.com/en-us/entra/identity-platform/reply-url',
      'https://learn.microsoft.com/en-us/entra/identity-platform/reference-microsoft-graph-app-manifest',
      'https://learn.microsoft.com/en-us/entra/identity-platform/scenario-desktop-app-configuration',
      'https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference',
      ...(groups
        ? [
            'https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims',
          ]
        : []),
    ],
    browser: true,
  };
}

function cloudflareSteps({
  proxyUrl,
  hasAudience,
  proxyHeader,
  claims,
  workload,
}: ConsoleStepsInput): ConsoleSteps {
  const byEmail = Boolean(claims.email || claims.email_domain);
  return {
    steps: [
      `Find out first how clients reach cc-lb. Open https://dash.cloudflare.com, then Zero Trust > Access controls > Applications, and look for an application that covers \`${proxyUrl}\`. Then request \`${proxyUrl}/anthropic/v1/models\` without credentials from a device that people work on, and look only at the status, the content type and the redirect target.`,
      proxyHeader
        ? `I chose sign-in by the header \`${proxyHeader}\`. It needs case A. In the other cases stop and tell me.`
        : 'Tell me which case it is, and how you know, before you go on:',
      'Case A: an application covers the proxy, and cc-lb itself answers (JSON, a 401 is fine). Devices already pass Access, for example through the Cloudflare One Client. Use that application, and in step 2 add `"proxy_header": "cf-access-jwt-assertion"` to the issuer. People then need no helper and no token exchange.',
      'Case B: no application covers the proxy, so clients reach it directly. People then use `cc-lb-auth`, which gets its token from an Access application. Ask me which application to use; it does not have to cover the proxy. Leave `proxy_header` out. Do not put Access in front of a running proxy: that blocks every client that does not sign in through Access.',
      'Case C: an application covers the proxy, and the answer is a redirect to `cloudflareaccess.com`. Coding tools cannot pass that page. Stop and tell me; do not weaken the application or its policies to get through.',
      ...(hasAudience
        ? [
            'The audience tag of the application must be the one in `audiences` below. If it is not, stop and ask me.',
          ]
        : []),
      'If I ask for a new application: "Create new application" > "Self-hosted and private" > "Add public hostname", then an Allow policy that I have approved.',
      'Open "Edit" for the application and copy the "Application Audience (AUD) Tag" from "Additional settings" into `audiences`.',
      "Read the team name from the team domain `https://<team>.cloudflareaccess.com` and use it in `issuer_url` and `jwks_uri`. Confirm it by fetching the team's `/cdn-cgi/access/certs`.",
      'Read the Allow policies of the application and tell me who they let in.',
      ...(byEmail
        ? [
            claims.allow_unverified_email
              ? 'The rule matches email and accepts unverified addresses, because Access tokens carry no `email_verified` claim. Check that every Allow policy requires a sign-in at an identity provider that proves the address. If one does not, stop and tell me.'
              : 'The rule matches email, but Access tokens carry no `email_verified` claim, so as written it refuses everyone. It only works with `"allow_unverified_email": true`. Set that only if every Allow policy requires a sign-in at an identity provider that proves the address, and only after I say yes.',
          ]
        : []),
      ...(workload
        ? [
            "Service tokens have an empty `sub`; their client ID is in `common_name`. To match one, set the issuer's `fallback_subject_claim` to `common_name`, and in the rule set `sub_exact` to that client ID and `allow_fallback_subject` to true.",
          ]
        : []),
    ],
    docs: [
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/self-hosted-public-app/',
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/',
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/application-token/',
    ],
    browser: true,
  };
}

function githubSteps({
  proxyUrl,
  hasAudience,
  claims,
}: ConsoleStepsInput): ConsoleSteps {
  const repository = claims.exact_claims?.repository ?? '<owner>/<repo>';
  return {
    steps: [
      'Nothing has to be created at GitHub; every workflow can ask GitHub for a token.',
      `Check that the repository \`${repository}\` exists, for example with \`gh repo view\`.`,
      'Read its numeric ID (`gh api repos/<owner>/<repo> --jq .id`) and propose adding it to the rule as `"repository_id"` in `exact_claims`. The name alone would also match a different repository that takes over the name later.',
      'Ask me whether every workflow of the repository may sign in, or only one branch or environment. GitHub has two formats for `sub`, with and without numeric IDs; look up which one the repository uses before you match on `sub`, or use the `ref` and `environment` claims instead.',
      ...(hasAudience
        ? []
        : [
            `The audience is an address we choose. Use \`${proxyUrl}\`, the public proxy URL.`,
          ]),
    ],
    docs: [
      'https://docs.github.com/en/actions/reference/security/oidc',
      'https://docs.github.com/en/actions/how-tos/secure-your-work/security-harden-deployments/oidc-in-cloud-providers',
    ],
    browser: false,
  };
}

function customSteps({
  issuerUrl,
  issuerKnown,
  hasAudience,
  workload,
}: ConsoleStepsInput): ConsoleSteps {
  const discovery = issuerKnown
    ? `Fetch \`${issuerUrl.replace(/\/+$/, '')}/.well-known/openid-configuration\` and work out which product this is.`
    : 'Ask me for the issuer URL, fetch its `/.well-known/openid-configuration` and work out which product this is.';
  if (workload) {
    return {
      steps: [
        `${discovery} Read that product's official documentation before you change anything.`,
        "For Kubernetes: `kubectl get --raw /.well-known/openid-configuration` shows the cluster's issuer. Ask me which cluster (context) to use. Only read from it.",
        'If cc-lb cannot reach the issuer over HTTPS, put the public keys into `inline_jwks` instead of using `jwks_uri` (Kubernetes: `kubectl get --raw /openid/v1/jwks`). They must then be updated by hand when the keys rotate; tell me so.',
        'Decide with me on an audience that only cc-lb accepts, and have the workload request its token for exactly that audience. In Kubernetes this is a projected service account token with `audience`.',
        'Match the exact subject. In Kubernetes it is `system:serviceaccount:<namespace>:<name>`.',
      ],
      docs: [
        'https://kubernetes.io/docs/tasks/configure-pod-container/configure-service-account/',
      ],
      browser: false,
    };
  }
  return {
    steps: [
      `${discovery} Read that product's official documentation on public (native) OpenID Connect clients before you change anything, and follow it instead of guessing menu names.`,
      reuseClient('public OpenID Connect client', hasAudience),
      `It needs: Authorization Code with PKCE, no client secret, the redirect address \`${REDIRECT_URI}\` (if the product compares the port, every \`cc-lb-auth\` profile needs \`redirect_port = ${REDIRECT_PORT}\` in its \`oidc\` table), and refresh tokens if the product offers them. Add Device Authorization only if I say that people sign in on machines without a browser.`,
      'Find out what the ID token contains: which value is in `aud`, and whether `email` and `email_verified` are present. cc-lb refuses an email rule when `email_verified` is not true.',
      'Copy the value of `aud`, normally the client ID, into `audiences`.',
    ],
    docs: [],
    browser: true,
  };
}

const BUILDERS: Record<
  AdminIdpPreset,
  (input: ConsoleStepsInput) => ConsoleSteps
> = {
  google_workspace: googleSteps,
  okta: oktaSteps,
  entra_id: entraSteps,
  cloudflare_access: cloudflareSteps,
  github_actions: githubSteps,
  custom_oidc: customSteps,
};

export function consoleSteps(input: ConsoleStepsInput): ConsoleSteps {
  return BUILDERS[input.preset](input);
}
