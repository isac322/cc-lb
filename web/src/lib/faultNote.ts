import type { Upstream } from './api';
import { isOAuthUpstreamKind } from './providers';
import type { UpstreamFault } from './upstreamState';

export interface FaultNote {
  /** Red: not serving now. Amber: stops soon. Neutral: anything else. */
  tone: 'danger' | 'warn' | 'neutral';
  /** Two or three words, the same in the list, the header and Connection. */
  words: string;
}

const WORDS: Record<
  Exclude<UpstreamFault['code'], 'credential_missing' | 'key_rejected'>,
  string
> = {
  credentials_unreadable: 'Sign-in unreadable',
  not_connected: 'Not connected',
  long_lived_rejected: 'Sign-in rejected',
  renewal_rejected: 'Sign-in rejected',
  long_lived_expired: 'Sign-in expired',
  refresh_token_expired: 'Sign-in expired',
  access_token_expired: 'Sign-in expired',
  long_lived_expiring: 'Sign-in expires soon',
  refresh_token_expiring: 'Sign-in expires soon',
  refresh_token_missing: 'Cannot renew sign-in',
  refresh_failing: 'Renewal failing',
  wif_reconfiguration: 'Exchange refused',
  apply_failed: 'Settings not applied',
  billing_stopped: 'Billing stopped',
  plan_inactive: 'Plan inactive',
  key_unchecked: 'Key not checked',
  key_check_failed: 'Last check failed',
};

function words({ code }: UpstreamFault, upstream: Upstream): string {
  if (code !== 'credential_missing' && code !== 'key_rejected') {
    return WORDS[code];
  }
  if (code === 'credential_missing') {
    if (isOAuthUpstreamKind(upstream.kind)) return 'Not connected';
    if (upstream.credential_mode === 'wif') return 'No workload identity';
    return upstream.kind === 'vertex_credential' ? 'No credential' : 'No key';
  }
  return upstream.kind === 'vertex_credential'
    ? 'Credential rejected'
    : 'Key rejected';
}

export function faultNote(fault: UpstreamFault, upstream: Upstream): FaultNote {
  const { code, serving } = fault;
  const stopsSoon =
    code !== 'refresh_failing' &&
    code !== 'key_unchecked' &&
    code !== 'key_check_failed' &&
    code !== 'apply_failed';
  return {
    tone: serving === false ? 'danger' : stopsSoon ? 'warn' : 'neutral',
    words: words(fault, upstream),
  };
}
