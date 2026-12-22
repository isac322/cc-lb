import { useEffect, useMemo, useState } from 'react';
import type {
  FederationExternalIdentity,
  FederationRule,
} from '../../../lib/api';
import { normalizeAuthorityUrl } from '../../../lib/federationRuleSummary';
import {
  useFederationIdentities,
  useFederationIssuers,
  useFederationRules,
  useFederationSigningKeys,
  usePrincipalNameMap,
  usePrincipals,
} from '../../../lib/queries';

/** The server returns the latest identities, at most this many. */
const IDENTITY_PAGE = 200;

const CLOCK_MS = 15_000;

/** Everything the page reads, with identities filed under their provider. */
export function useFederationData() {
  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  const identitiesQuery = useFederationIdentities();
  const keysQuery = useFederationSigningKeys();
  const principalsQuery = usePrincipals();
  const principalNames = usePrincipalNameMap();

  // One clock for every "ago" on the page, so two mentions of the same sign-in
  // always read the same. New data moves it on at once.
  const [tick, setTick] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setTick(Date.now()), CLOCK_MS);
    return () => clearInterval(timer);
  }, []);
  const nowUnixSecs = Math.max(tick, identitiesQuery.dataUpdatedAt ?? 0) / 1000;

  const issuers = issuersQuery.data?.issuers;
  const rules = rulesQuery.data?.rules;
  const identities = identitiesQuery.data?.identities;

  const rulesByIssuer = useMemo(() => {
    if (!rules) return null;
    const map = new Map<string, FederationRule[]>();
    for (const rule of rules) {
      const list = map.get(rule.issuer_id);
      if (list) list.push(rule);
      else map.set(rule.issuer_id, [rule]);
    }
    return map;
  }, [rules]);

  // An exact address wins; without its trailing slash it counts only when a
  // single provider answers to it. Nothing is unmatched until both are loaded.
  const filed = useMemo(() => {
    if (!issuers || !identities) return null;
    const exact = new Map<string, string>();
    const loose = new Map<string, string | null>();
    for (const { id, issuer_url } of issuers) {
      exact.set(issuer_url, id);
      const key = normalizeAuthorityUrl(issuer_url);
      loose.set(key, loose.has(key) ? null : id);
    }
    const byIssuer = new Map<string, FederationExternalIdentity[]>();
    const unmatched: FederationExternalIdentity[] = [];
    for (const identity of identities) {
      const issuerId =
        exact.get(identity.authority) ??
        loose.get(normalizeAuthorityUrl(identity.authority));
      const list = issuerId ? (byIssuer.get(issuerId) ?? []) : unmatched;
      list.push(identity);
      if (issuerId) byIssuer.set(issuerId, list);
    }
    return { byIssuer, unmatched };
  }, [issuers, identities]);

  const refetch = () =>
    Promise.all([
      issuersQuery.refetch(),
      rulesQuery.refetch(),
      identitiesQuery.refetch(),
      keysQuery.refetch(),
      principalsQuery.refetch(),
    ]);

  return {
    issuersQuery,
    rulesQuery,
    identitiesQuery,
    keysQuery,
    principalsQuery,
    principalNames,
    /** `null` until rules are loaded. */
    rulesByIssuer,
    /** `null` until providers and identities are both loaded. */
    identitiesByIssuer: filed?.byIssuer ?? null,
    unmatched: filed?.unmatched ?? [],
    identitiesCapped: (identities?.length ?? 0) >= IDENTITY_PAGE,
    nowUnixSecs,
    refetch,
  };
}

export type FederationData = ReturnType<typeof useFederationData>;
