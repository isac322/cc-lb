import { Braces } from 'lucide-react';
import type { ProviderFamily } from '../../lib/providers';
import { ProviderLogo } from '../ui/ProviderLogo';
import type { ConnectClientId, ProviderEndpointRow } from './connectGenerators';

export interface ConnectClient {
  id: ConnectClientId;
  label: string;
  /** Harness id in Logs, when cc-lb recognises the tool. */
  harness?: string;
  /** Narrows Logs when the tool itself is not recognised there. */
  provider?: ProviderFamily;
  /** The one address the tool talks to; absent when it uses all of them. */
  endpoint?: ProviderEndpointRow['id'];
}

export const CONNECT_CLIENTS: readonly ConnectClient[] = [
  {
    id: 'claude',
    label: 'Claude Code',
    harness: 'claude_code',
    endpoint: 'anthropic',
  },
  { id: 'codex', label: 'Codex CLI', harness: 'codex', endpoint: 'codex' },
  {
    id: 'gemini',
    label: 'Gemini CLI',
    provider: 'gemini',
    endpoint: 'gemini',
  },
  { id: 'omp', label: 'oh-my-pi', harness: 'omp' },
  { id: 'opencode', label: 'OpenCode', harness: 'opencode' },
  { id: 'sdk', label: 'SDK or curl' },
];

export function isConnectClientId(value: unknown): value is ConnectClientId {
  return CONNECT_CLIENTS.some((client) => client.id === value);
}

export function connectClient(id: ConnectClientId): ConnectClient {
  const client = CONNECT_CLIENTS.find((candidate) => candidate.id === id);
  if (!client) throw new Error(`Unknown client ${id}`);
  return client;
}

// Claude Code and OpenCode: Simple Icons (https://simpleicons.org), CC0 1.0.
// oh-my-pi: one-colour redraw of the pi in src/assets/harness/omp.png.
const MARK_PATHS = {
  claude:
    'M21 10.5h3v3h-3v3h-1.5v3H18v-3h-1.5v3H15v-3H9v3H7.5v-3H6v3H4.5v-3H3v-3H0v-3h3v-6h18Zm-15 0h1.5v-3H6Zm10.5 0H18v-3h-1.5z',
  omp: 'M1.5 4.5h21V9H18v12h-4.5V9H9v7.5H4.5V9h-3z',
  opencode: 'M22 24H2V0h20zM17 4.8H7v14.4h10z',
} as const;

/** The tool's mark in the current text colour. Decorative: the name is beside it. */
export function ClientMark({ client }: { client: ConnectClientId }) {
  switch (client) {
    case 'codex':
    case 'gemini':
      return (
        <span aria-hidden="true" className="inline-flex">
          <ProviderLogo
            provider={client === 'codex' ? 'openai' : 'gemini'}
            title=""
            size={18}
          />
        </span>
      );
    case 'sdk':
      return (
        <Braces
          aria-hidden="true"
          className="size-[18px] shrink-0"
          strokeWidth={1.75}
        />
      );
    default:
      return (
        <svg
          aria-hidden="true"
          viewBox="0 0 24 24"
          fill="currentColor"
          fillRule="evenodd"
          className="size-[18px] shrink-0"
        >
          <path d={MARK_PATHS[client]} />
        </svg>
      );
  }
}
