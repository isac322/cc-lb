import {
  type UserAuthMode,
  validateProfileName,
} from '../federation/setupGenerators';
import { isConnectClientId } from './clients';
import type { ConnectAuthKind, ConnectClientId } from './connectGenerators';
import type { SetupFormat } from './SetupText';

/**
 * Every choice on Connect, as it stands in the address, so that a copied link
 * opens the same setup. What stands at its default is absent.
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

export type ConnectKey = keyof ConnectSearch;
/** Choices that are typed: they reach the address when the field is left. */
export type TypedChoice =
  'origin' | 'access_url' | 'client_id' | 'token_file' | 'profile' | 'config';

/**
 * The address as it was opened, before anything is checked. A number that did
 * not survive the router's reading of a bare value stays a number.
 */
export type ConnectAddress = { [Key in ConnectKey]?: string | number };

const AUTH_KINDS: readonly string[] = [
  'federation',
  'static',
] satisfies ConnectAuthKind[];
const MODES: readonly string[] = [
  'proxy_header',
  'cloudflare_access',
  'oidc',
  'workload_file',
] satisfies UserAuthMode[];
const FORMATS: readonly string[] = ['prompt', 'manual'] satisfies SetupFormat[];

const MAX_TEXT = 500;
const ID = /^[A-Za-z0-9._:-]+$/;
const URL_TEXT = /^[A-Za-z0-9._~:/[\]-]+$/;

/**
 * A link can come from anyone, and its values end up in a prompt that an agent
 * carries out. Each accepts only the characters it needs: none has a space, so
 * none can hold a sentence or a command.
 */
const ACCEPTS: Record<ConnectKey, (value: string) => boolean> = {
  tool: isConnectClientId,
  auth: (value) => AUTH_KINDS.includes(value),
  issuer: (value) => ID.test(value),
  rule: (value) => ID.test(value),
  mode: (value) => MODES.includes(value),
  origin: (value) => URL_TEXT.test(value),
  access_url: (value) => URL_TEXT.test(value),
  client_id: (value) => /^[A-Za-z0-9._~:/@+=-]+$/.test(value),
  token_file: (value) =>
    /^(?:\$HOME\/|~\/|[A-Za-z]:[\\/])?[A-Za-z0-9._@/\\-]+$/.test(value),
  profile: (value) => validateProfileName(value) === null,
  config: (value) => /^(?:\$HOME\/|~\/)?[A-Za-z0-9._@/-]+$/.test(value),
  output: (value) => FORMATS.includes(value),
};
const KEYS = Object.keys(ACCEPTS) as ConnectKey[];

/** Whether a value can stand in a link, and so in the setup. */
export function isLinkable(key: ConnectKey, value: string): boolean {
  return value.length <= MAX_TEXT && ACCEPTS[key](value);
}

export function sameChoices(a: ConnectSearch, b: ConnectSearch): boolean {
  return KEYS.every((key) => a[key] === b[key]);
}

function rawValue(value: unknown): string | number | undefined {
  if (value === undefined) return undefined;
  if (typeof value === 'number')
    return Number.isSafeInteger(value) ? String(value) : value;
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text.trim() || undefined;
}

export function parseConnectSearch(
  search: Record<string, unknown>,
): ConnectAddress {
  return Object.fromEntries(KEYS.map((key) => [key, rawValue(search[key])]));
}

/** The choices an address makes, and what it holds that is none. */
export function readConnectAddress(address: ConnectAddress): {
  search: ConnectSearch;
  unusable: readonly ConnectKey[];
} {
  const search: Partial<Record<ConnectKey, string>> = {};
  const unusable: ConnectKey[] = [];
  for (const key of KEYS) {
    const value = address[key];
    if (value === undefined) continue;
    if (typeof value === 'string' && isLinkable(key, value))
      search[key] = value;
    else unusable.push(key);
  }
  return { search: search as ConnectSearch, unusable };
}
