import type { FederationMatchClaims } from '../../lib/api';

// The OpenID Connect client that `cc-lb-auth login` acts as. The setup of the
// identity provider registers it and every client profile repeats it, so both
// take it from here. `cc-lb-auth` itself defaults to a random port and to
// BASE_SCOPES (crates/cc-lb-auth-cli/src/config.rs).

/** Fixed, because not every provider ignores the port of a loopback address. */
export const REDIRECT_PORT = 8400;
export const REDIRECT_URI = `http://127.0.0.1:${REDIRECT_PORT}/callback`;
export const BASE_SCOPES: readonly string[] = ['openid', 'profile', 'email'];
/** For providers that return a refresh token only when asked for it. */
export const OFFLINE_SCOPES: readonly string[] = [
  ...BASE_SCOPES,
  'offline_access',
];

export interface BrowserSignInClient {
  provider: 'google' | 'okta' | 'entra' | 'other';
  scopes: readonly string[];
  /** Null where any port works, so none has to be free. */
  redirectPort: number | null;
}

function providerOf(issuerUrl: string): BrowserSignInClient['provider'] {
  if (!URL.canParse(issuerUrl)) return 'other';
  const { hostname, pathname } = new URL(issuerUrl);
  if (hostname === 'accounts.google.com') return 'google';
  if (
    /(^|\.)(okta|oktapreview|okta-emea)\.com$/.test(hostname) ||
    // An Okta authorization server behind the organization's own domain.
    /^\/oauth2\/[A-Za-z0-9]+\/?$/.test(pathname)
  ) {
    return 'okta';
  }
  if (
    /^login\.(partner\.)?microsoftonline\.(com|us|cn)$/.test(hostname) ||
    hostname === 'sts.windows.net'
  ) {
    return 'entra';
  }
  return 'other';
}

/** The client for one issuer, given what its rules look at. */
export function browserSignInClient(
  issuerUrl: string,
  claims: readonly Pick<FederationMatchClaims, 'groups_any'>[] = [],
): BrowserSignInClient {
  const provider = providerOf(issuerUrl);
  switch (provider) {
    case 'google':
      return { provider, scopes: BASE_SCOPES, redirectPort: null };
    case 'okta':
      return {
        provider,
        // Only the organization's own server has a `groups` scope. A custom one
        // puts the claim in every ID token and refuses a scope it lacks.
        scopes:
          !issuerUrl.includes('/oauth2/') &&
          claims.some((claim) => claim.groups_any?.length)
            ? [...OFFLINE_SCOPES, 'groups']
            : OFFLINE_SCOPES,
        redirectPort: REDIRECT_PORT,
      };
    case 'entra':
      return { provider, scopes: OFFLINE_SCOPES, redirectPort: REDIRECT_PORT };
    default:
      return { provider, scopes: BASE_SCOPES, redirectPort: REDIRECT_PORT };
  }
}

/** Lines for `[profiles.<name>.oidc]`; what `cc-lb-auth` assumes is left out. */
export function browserClientToml({
  scopes,
  redirectPort,
}: Pick<BrowserSignInClient, 'scopes' | 'redirectPort'>): string[] {
  return [
    ...(scopes.length > BASE_SCOPES.length
      ? [
          `scopes = [${scopes.map((scope) => JSON.stringify(scope)).join(', ')}]`,
        ]
      : []),
    ...(redirectPort === null ? [] : [`redirect_port = ${redirectPort}`]),
  ];
}
