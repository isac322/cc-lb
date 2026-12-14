const FALLBACK_PROXY_ORIGIN = 'https://proxy.example.com';

export function normalizeOrigin(raw?: string | null): string {
  return (raw ?? '').trim().replace(/\/+$/, '');
}

function resolveBrowserOrigin(): string {
  if (typeof window !== 'undefined' && window.location?.origin) {
    return normalizeOrigin(window.location.origin) || FALLBACK_PROXY_ORIGIN;
  }
  return FALLBACK_PROXY_ORIGIN;
}

/**
 * Resolves the default Proxy origin URL from server configuration
 * (`listener.public_proxy_url`), falling back to the current browser origin.
 */
export function resolveDefaultProxyOrigin(
  serverDefault?: string | null,
): string {
  return normalizeOrigin(serverDefault) || resolveBrowserOrigin();
}
