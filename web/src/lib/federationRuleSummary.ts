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
