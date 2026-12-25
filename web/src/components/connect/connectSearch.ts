import type { UserAuthMode } from '../federation/setupGenerators';
import { isConnectClientId } from './clients';
import type { ConnectAuthKind, ConnectClientId } from './connectGenerators';
import type { SetupFormat } from './SetupText';

/**
 * Every choice on Connect, as it stands in the address, so that a copied link
 * opens the same setup. What nobody chose is absent and follows the server.
 */
export interface ConnectSearch {
  tool?: ConnectClientId;
  auth?: ConnectAuthKind;
  /** ID of the identity provider. */
  issuer?: string;
  /** ID of the mapping rule; absent when the server picks it. */
  rule?: string;
  mode?: UserAuthMode;
  origin?: string;
  access_url?: string;
  client_id?: string;
  token_file?: string;
  profile?: string;
  config?: string;
  output?: SetupFormat;
}

const MODES: readonly unknown[] = [
  'proxy_header',
  'cloudflare_access',
  'oidc',
  'workload_file',
] satisfies UserAuthMode[];

const MAX_TEXT = 500;

/**
 * One line of plain text. A link can come from anyone and these values end up
 * in a prompt and in shell commands, so nothing may break out of its line.
 */
export function isPlainLine(value: string): boolean {
  return (
    value.length <= MAX_TEXT && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}`]/u.test(value)
  );
}

function text(value: unknown): string | undefined {
  // The router reads a bare number in the address as a number.
  const line = typeof value === 'number' ? String(value) : value;
  if (typeof line !== 'string') return undefined;
  const trimmed = line.trim();
  return trimmed && isPlainLine(trimmed) ? trimmed : undefined;
}

export function parseConnectSearch(
  search: Record<string, unknown>,
): ConnectSearch {
  const { tool, auth, mode, output } = search;
  return {
    tool: isConnectClientId(tool) ? tool : undefined,
    auth: auth === 'federation' || auth === 'static' ? auth : undefined,
    issuer: text(search.issuer),
    rule: text(search.rule),
    mode: MODES.includes(mode) ? (mode as UserAuthMode) : undefined,
    origin: text(search.origin),
    access_url: text(search.access_url),
    client_id: text(search.client_id),
    token_file: text(search.token_file),
    profile: text(search.profile),
    config: text(search.config),
    output: output === 'manual' ? output : undefined,
  };
}
