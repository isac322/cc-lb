import { Link } from '@tanstack/react-router';
import { useRef, useState } from 'react';
import { toast } from 'sonner';
import { type FederationRule, isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { failureText } from '../../../lib/errors';
import {
  type FederationExternalIdentity,
  type Principal,
  useFederationIdentities,
  useFederationIssuers,
  useFederationRules,
  useUnlinkFederationIdentity,
} from '../../../lib/queries';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { DetailSection } from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import {
  Button,
  Notice,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { joinWords, windowWords } from './model';

/** Who a rule lets in, in words: "Anyone at @example.com in design". */
function ruleWho(rule: FederationRule): string {
  const claims = rule.match_claims;
  const parts: string[] = [];
  if (claims.email) parts.push(claims.email);
  if (claims.email_domain) parts.push(`anyone at @${claims.email_domain}`);
  if (claims.sub_exact) parts.push(`subject ${claims.sub_exact}`);
  if (claims.sub_prefix) {
    parts.push(`subjects that start with ${claims.sub_prefix}`);
  }
  if (claims.groups_any?.length) {
    parts.push(`in ${joinWords(claims.groups_any, 'or')}`);
  }
  if (claims.audiences_any?.length) {
    parts.push(`with audience ${joinWords(claims.audiences_any, 'or')}`);
  }
  for (const [claim, value] of Object.entries(claims.exact_claims ?? {})) {
    parts.push(`with ${claim} = ${String(value)}`);
  }
  const text =
    parts.length > 0 ? parts.join(', ') : 'anyone with a valid token';
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export function SignInSection({ principal }: { principal: Principal }) {
  const canUnlink = useOrdinaryPermission()('federation_identities:delete');
  const rules = useFederationRules();
  const issuers = useFederationIssuers();
  const identities = useFederationIdentities(principal.id);
  const unlink = useUnlinkFederationIdentity();
  // `isPending` is published a render late; a second click must not send two.
  const inFlight = useRef(false);
  const [target, setTarget] = useState<FederationExternalIdentity | null>(null);
  const [unlinkOpen, setUnlinkOpen] = useState(false);

  const issuerById = new Map(
    (issuers.data?.issuers ?? []).map((issuer) => [issuer.id, issuer]),
  );
  const targeting = (rules.data?.rules ?? []).filter(
    (rule) =>
      rule.mapping_mode === 'explicit_principal' &&
      rule.target_principal_id === principal.id,
  );
  const linked = identities.data?.identities ?? [];
  const queries = [rules, identities, issuers];
  const denied = queries.filter((query) => isPermissionDenied(query.error));
  const failed = queries.filter(
    (query) => query.isError && !isPermissionDenied(query.error),
  );
  const loading =
    (rules.isLoading && rules.data === undefined) ||
    (identities.isLoading && identities.data === undefined);
  const empty = targeting.length === 0 && linked.length === 0;

  const nameOf = (identity: FederationExternalIdentity) =>
    identity.email_snapshot ?? identity.subject;

  return (
    <DetailSection
      title="Federated sign-in"
      action={
        <Link to="/federation" className={SECTION_LINK_CLASS}>
          Manage in Federation
        </Link>
      }
    >
      {denied.length === queries.length ? (
        <PermissionState headingLevel={4} />
      ) : (
        <>
          {failed.length > 0 ? (
            <LoadFailure
              what="sign-in details"
              error={failed[0]?.error}
              onRetry={() =>
                Promise.all(failed.map((query) => query.refetch()))
              }
              stale={!empty}
            />
          ) : null}
          {denied.length > 0 ? (
            <Notice tone="info">
              Your role can see only part of the federation setup.
            </Notice>
          ) : null}
          {loading ? (
            <div className="flex flex-col gap-3 border-y border-row py-3.5">
              <Skeleton className="h-4 w-2/3" />
              <Skeleton className="h-4 w-1/2" />
            </div>
          ) : empty ? (
            failed.length > 0 || denied.length > 0 ? null : (
              <p className="border-y border-row py-3.5 text-body text-text-muted">
                None
              </p>
            )
          ) : (
            <div className="flex flex-col gap-6">
              {linked.length > 0 ? (
                <section aria-label="Signed in">
                  <h4 className="text-caption text-text-faint">Signed in</h4>
                  <ul className="mt-1.5 border-t border-row">
                    {linked.map((identity) => (
                      <li
                        key={identity.id}
                        className="flex min-h-12 items-center gap-4 border-b border-row py-2"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="text-body font-medium text-text wrap-anywhere">
                            {nameOf(identity)}
                          </div>
                          <div className="mt-0.5 flex flex-wrap gap-x-1.5 text-body-sm text-text-faint">
                            <span>
                              Last seen{' '}
                              <RelativeTime
                                ts={identity.last_seen_unix_secs * 1000}
                              />
                              {' through '}
                              {(identity.issuer_id &&
                                issuerById.get(identity.issuer_id)?.name) ||
                                identity.authority}
                            </span>
                            <span className="basis-full font-mono text-data wrap-anywhere">
                              {identity.email_snapshot
                                ? `${identity.subject} · `
                                : null}
                              {identity.authority}
                            </span>
                          </div>
                        </div>
                        {canUnlink ? (
                          <Button
                            variant="danger"
                            className="lg:-mr-3"
                            aria-label={`Unlink ${nameOf(identity)}`}
                            onClick={() => {
                              setTarget(identity);
                              setUnlinkOpen(true);
                            }}
                          >
                            Unlink
                          </Button>
                        ) : null}
                      </li>
                    ))}
                  </ul>
                </section>
              ) : null}
              {targeting.length > 0 ? (
                <section
                  aria-label="Rules that lead here"
                  data-testid="principal-federation-rules"
                >
                  <h4 className="text-caption text-text-faint">
                    Rules that lead here
                  </h4>
                  <ul className="mt-1.5 border-t border-row">
                    {targeting.map((rule) => {
                      const issuer = issuerById.get(rule.issuer_id);
                      return (
                        <li
                          key={rule.id}
                          className="border-b border-row py-2.5"
                        >
                          <div className="flex flex-wrap items-baseline gap-x-2 text-body">
                            <Link
                              to="/federation"
                              search={{ selectedId: rule.issuer_id }}
                              className="rounded-xs font-medium text-accent-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                            >
                              {rule.name}
                            </Link>
                            {rule.enabled ? null : (
                              <span className="text-warn-text">Off</span>
                            )}
                            {issuer && !issuer.enabled ? (
                              <span className="text-warn-text">
                                {issuer.name} is off
                              </span>
                            ) : null}
                          </div>
                          <p className="mt-0.5 text-body-sm text-text-muted wrap-anywhere">
                            {ruleWho(rule)}, from{' '}
                            {issuer?.name ?? rule.issuer_id}. Access lasts{' '}
                            {windowWords(rule.token_ttl_secs).replace(
                              /^(?=[a-z])/,
                              '1 ',
                            )}
                            .
                          </p>
                          <p className="mt-0.5 font-mono text-data text-text-faint wrap-anywhere">
                            {rule.id}
                            {issuer ? ` · ${issuer.issuer_url}` : null}
                          </p>
                        </li>
                      );
                    })}
                  </ul>
                </section>
              ) : null}
            </div>
          )}
        </>
      )}
      <ImpactDialog
        open={unlinkOpen && canUnlink}
        title={target ? `Unlink ${nameOf(target)}?` : 'Unlink identity?'}
        stops={
          target
            ? [
                `${target.subject} at ${target.authority} no longer acts as ${principal.name}.`,
                'If a federation rule still matches it, its next sign-in may link it again.',
              ]
            : []
        }
        confirmLabel="Unlink identity"
        pending={unlink.isPending}
        error={
          unlink.error ? failureText('Not unlinked', unlink.error) : undefined
        }
        onCancel={() => {
          unlink.reset();
          setUnlinkOpen(false);
        }}
        onConfirm={() => {
          if (!target || inFlight.current) return;
          inFlight.current = true;
          unlink.mutate(target.id, {
            onSuccess: () => {
              toast.success(`${nameOf(target)} unlinked`);
              setUnlinkOpen(false);
            },
            onSettled: () => {
              inFlight.current = false;
            },
          });
        }}
      />
    </DetailSection>
  );
}
