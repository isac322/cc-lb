export function normalizeOrigin(raw?: string | null): string {
  return (raw ?? '').trim().replace(/\/+$/, '');
}

/** The proxy address the operator published, or '' while nobody has said it. */
export function resolveDefaultProxyOrigin(
  serverDefault?: string | null,
): string {
  return normalizeOrigin(serverDefault);
}
