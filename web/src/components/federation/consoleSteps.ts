// What the setup prompt says about each identity provider: the steps in the
// provider's own console and the client settings those steps lead to. Console
// wording follows the official pages listed in `docs`. Anything those pages do
// not confirm is phrased as something for the agent to look up.
import type { FederationMatchClaims } from '../../lib/api';
import type { AdminIdpPreset } from './setupGenerators';

export interface ConsoleStepsInput {
  preset: AdminIdpPreset;
  proxyUrl: string;
  /** Okta address, or Entra domain or tenant ID, as the operator typed it. */
  account: string;
  issuerUrl: string;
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
  /** Settings of a `cc-lb-auth` sign-in; null when nobody signs in with it. */
  client: { scopes: string[]; redirectPort: number | null } | null;
}

/** Fixed, because not every provider ignores the port of a loopback address. */
const REDIRECT_PORT = 8400;
const REDIRECT_URI = `http://127.0.0.1:${REDIRECT_PORT}/callback`;
const BASE_SCOPES = ['openid', 'profile', 'email'];
const OFFLINE_SCOPES = [...BASE_SCOPES, 'offline_access'];

const CLIENT_NAME = '`cc-lb`';

function reuseClient(what: string, hasAudience: boolean): string {
  return hasAudience
    ? `Find the ${what} whose ID is in \`audiences\` below. If it does not exist, stop and ask me. Change only what the next points require.`
    : `Look for an existing ${what} made for cc-lb and show it to me before you reuse it. Otherwise create a new one. Never repurpose a client that another product uses.`;
}

function googleSteps({ hasAudience, claims }: ConsoleStepsInput): ConsoleSteps {
  return {
    steps: [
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
    client: { scopes: BASE_SCOPES, redirectPort: null },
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
      `To create it: Applications > "Create App Integration" > "OIDC - OpenID Connect" > "Native Application" > name ${CLIENT_NAME}.`,
      `Grant types: Authorization Code and Refresh Token. Ask me whether people also sign in on machines without a browser; only then add Device Authorization. Client authentication: None, with PKCE required.`,
      `Sign-in redirect URI: \`${REDIRECT_URI}\`. The port is part of the match in Okta, so the client uses this fixed port.`,
      'Ask me who gets access: everyone, or selected groups. Do not decide it for me.',
      'With a custom authorization server, check on its "Access Policies" tab that a policy and rule allow this client, the grant types above and the scopes below. Show me any change first.',
      ...(groups
        ? [
            'The rule matches groups. Make sure the ID token carries a `groups` claim, following the groups claim page below for the server you use, and limit its filter to the groups in the rule.',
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
    client: {
      scopes: groups ? [...OFFLINE_SCOPES, 'groups'] : OFFLINE_SCOPES,
      redirectPort: REDIRECT_PORT,
    },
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
      ...(issuerUrl.includes('<')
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
    client: { scopes: OFFLINE_SCOPES, redirectPort: REDIRECT_PORT },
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
      `Open https://dash.cloudflare.com, then Zero Trust > Access controls > Applications. Find the application that covers \`${proxyUrl}\`.`,
      ...(hasAudience
        ? [
            'Its audience tag must be the one in `audiences` below. If it is not, stop and ask me.',
          ]
        : []),
      'If there is none, stop and ask me before you create one: putting Access in front of a running proxy blocks every client that does not sign in through Access. To create it: "Create new application" > "Self-hosted and private" > "Add public hostname", then an Allow policy that I have approved.',
      'Open "Edit" for the application and copy the "Application Audience (AUD) Tag" from "Additional settings" into `audiences`.',
      "Read the team name from the team domain `https://<team>.cloudflareaccess.com` and use it in `issuer_url` and `jwks_uri`. Confirm it by fetching the team's `/cdn-cgi/access/certs`.",
      'Read the Allow policies of the application and tell me who they let in.',
      ...(byEmail
        ? [
            'The rule matches email, but Access tokens carry no `email_verified` claim. The rule only works with `"allow_unverified_email": true`. Set it only if every Allow policy requires a sign-in at an identity provider that proves the address, and only after I say yes.',
          ]
        : []),
      ...(workload
        ? [
            "Service tokens have an empty `sub`; their client ID is in `common_name`. To match one, set the issuer's `fallback_subject_claim` to `common_name`, and in the rule set `sub_exact` to that client ID and `allow_fallback_subject` to true.",
          ]
        : []),
      ...(proxyHeader
        ? []
        : [
            'Tell me about the second way to connect: with `"proxy_header": "cf-access-jwt-assertion"` on the issuer, devices that already pass Access need no helper and no token exchange. It is safe only if nobody can reach cc-lb around Cloudflare. Leave it out unless I ask for it.',
          ]),
    ],
    docs: [
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/self-hosted-public-app/',
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/',
      'https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/application-token/',
    ],
    client: null,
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
    client: null,
  };
}

function customSteps({
  issuerUrl,
  hasAudience,
  workload,
}: ConsoleStepsInput): ConsoleSteps {
  const known = !issuerUrl.includes('idp.example.com');
  const discovery = known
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
      client: null,
    };
  }
  return {
    steps: [
      `${discovery} Read that product's official documentation on public (native) OpenID Connect clients before you change anything, and follow it instead of guessing menu names.`,
      reuseClient('public OpenID Connect client', hasAudience),
      `It needs: Authorization Code with PKCE, no client secret, the redirect address \`${REDIRECT_URI}\`, and refresh tokens if the product offers them. Add Device Authorization only if I say that people sign in on machines without a browser.`,
      'Find out what the ID token contains: which value is in `aud`, and whether `email` and `email_verified` are present. cc-lb refuses an email rule when `email_verified` is not true.',
      'Copy the value of `aud`, normally the client ID, into `audiences`.',
    ],
    docs: [],
    client: { scopes: BASE_SCOPES, redirectPort: REDIRECT_PORT },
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
