import type { FederationRule } from './api';

export function summarizeRuleClaims(
  rule: Pick<FederationRule, 'match_claims'>,
): string {
  const parts: string[] = [];
  const mc = rule.match_claims;
  if (mc.sub_exact) parts.push(`sub=${mc.sub_exact}`);
  if (mc.sub_prefix) parts.push(`sub~${mc.sub_prefix}*`);
  if (mc.email) parts.push(`email=${mc.email}`);
  if (mc.email_domain) parts.push(`@${mc.email_domain}`);
  if (mc.groups_any && mc.groups_any.length > 0) {
    parts.push(`groups:[${mc.groups_any.join(',')}]`);
  }
  if (mc.audiences_any?.length) {
    parts.push(`aud:[${mc.audiences_any.join(',')}]`);
  }
  if (mc.exact_claims) {
    for (const [k, v] of Object.entries(mc.exact_claims)) {
      parts.push(`${k}=${v}`);
    }
  }
  return parts.length > 0 ? parts.join(' · ') : 'any valid token';
}

export interface StructuredRuleClaim {
  key: string;
  value: string;
  isFlag?: boolean;
}

export function structuredRuleClaims(
  rule: Pick<FederationRule, 'match_claims'>,
): StructuredRuleClaim[] {
  const list: StructuredRuleClaim[] = [];
  const mc = rule.match_claims;
  if (mc.sub_exact) list.push({ key: 'sub', value: mc.sub_exact });
  if (mc.sub_prefix) list.push({ key: 'sub~', value: `${mc.sub_prefix}*` });
  if (mc.email) list.push({ key: 'email', value: mc.email });
  if (mc.email_domain)
    list.push({ key: 'domain', value: `@${mc.email_domain}` });
  if (mc.groups_any?.length) {
    for (const group of mc.groups_any) {
      list.push({ key: 'group', value: group });
    }
  }
  if (mc.audiences_any?.length) {
    for (const audience of mc.audiences_any) {
      list.push({ key: 'aud', value: audience });
    }
  }
  if (mc.exact_claims) {
    for (const [key, value] of Object.entries(mc.exact_claims)) {
      list.push({ key, value });
    }
  }
  if (mc.allow_fallback_subject) {
    list.push({ key: 'fallback sub', value: 'allowed', isFlag: true });
  }
  return list;
}

export function middleTruncate(value: string, head = 22, tail = 12): string {
  if (value.length <= head + tail + 3) return value;
  return `${value.slice(0, head)}…${value.slice(-tail)}`;
}

export function shortIssuerHost(url: string): string {
  try {
    const parsed = new URL(url);
    const path =
      parsed.pathname && parsed.pathname !== '/' ? parsed.pathname : '';
    if (path.length > 24) {
      const segments = path.split('/').filter(Boolean);
      const last = segments[segments.length - 1] ?? '';
      return `${parsed.host}/…/${last}`;
    }
    return `${parsed.host}${path}`;
  } catch {
    return url;
  }
}

export function formatTokenTtl(secs: number): string {
  if (secs > 0 && secs % 3600 === 0) return `${secs / 3600}h`;
  if (secs > 0 && secs % 60 === 0) return `${secs / 60}m`;
  return `${secs}s`;
}

export function normalizeAuthorityUrl(url: string): string {
  return url.trim().replace(/\/+$/, '');
}
