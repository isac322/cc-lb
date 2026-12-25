import {
  apiKeyAccessOf,
  type UpstreamOAuthStatusResponse,
} from '../../lib/api';
import { isMissingCredentialError } from '../../lib/providers';
import type { Upstream } from '../../lib/queries';
import { isAnthropicBaseUrl } from './connect/apiKeyCopy';

/** How an upstream signs in, in words, while nothing is wrong with it. */
export interface ConnectionHealth {
  tone: 'ok' | 'neutral';
  label: string;
}

export function signInHealth(
  entry: UpstreamOAuthStatusResponse,
  nowUnixSecs: number,
): ConnectionHealth {
  if (entry.status === 'corrupted') {
    return { tone: 'neutral', label: 'Sign-in unreadable' };
  }
  if (entry.status === 'wrong_kind') {
    return { tone: 'neutral', label: 'Unknown' };
  }
  if (!entry.has_credentials || entry.status === 'missing') {
    return { tone: 'neutral', label: 'Not connected' };
  }
  const accessEnded =
    entry.expires_at_unix_secs != null &&
    entry.expires_at_unix_secs <= nowUnixSecs;
  if (accessEnded) {
    return {
      tone: 'neutral',
      label: entry.can_refresh ? 'Renewing' : 'Sign-in expired',
    };
  }
  return { tone: 'ok', label: 'Connected' };
}

/** Who answered the key check. */
function keyVendor(upstream: Upstream): string {
  switch (upstream.kind) {
    case 'anthropic_api_key':
      return isAnthropicBaseUrl(upstream.base_url ?? '')
        ? 'Anthropic'
        : 'your endpoint';
    case 'openai_api_key':
      return 'OpenAI';
    case 'vertex_api_key':
      return 'Vertex AI';
    case 'xai_api_key':
      return 'xAI';
    case 'muse_api_key':
      return 'Meta';
    default:
      return 'Google';
  }
}

/** The same for a key, a Google credential and a workload identity. */
export function credentialHealth(
  upstream: Upstream,
  applyError: string | null = upstream.status.last_apply_error,
): ConnectionHealth {
  const access = apiKeyAccessOf(upstream);
  const missing = isMissingCredentialError(applyError);
  if (upstream.credential_mode === 'wif') {
    if (missing || !upstream.wif_config) {
      return { tone: 'neutral', label: 'Not set up' };
    }
    const verified =
      Boolean(upstream.wif_principal) ||
      upstream.api_key_access?.verified === true;
    return verified && !applyError
      ? { tone: 'ok', label: 'Verified' }
      : { tone: 'neutral', label: 'Not verified yet' };
  }
  if (upstream.kind === 'vertex_credential') {
    return access?.verified
      ? { tone: 'ok', label: 'Credential accepted' }
      : { tone: 'neutral', label: 'Not checked yet' };
  }
  if (missing) return { tone: 'neutral', label: 'No key' };
  if (access?.inference === 'denied') {
    return { tone: 'neutral', label: 'Key rejected' };
  }
  if (access?.inference === 'subscription_only') {
    return { tone: 'neutral', label: 'Muse Code only' };
  }
  return access?.verified
    ? { tone: 'ok', label: `Accepted by ${keyVendor(upstream)}` }
    : { tone: 'neutral', label: 'Not verified' };
}
