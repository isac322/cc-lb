// A rule said as a sentence: who signs in, what they become, for how long.
import { Link } from '@tanstack/react-router';
import { ArrowRight } from 'lucide-react';
import { Fragment, type ReactNode } from 'react';
import type {
  FederationJitLimit,
  FederationJitNameSource,
  FederationJitTemplate,
  FederationMappingMode,
  FederationMatchClaims,
} from '../../../lib/api';
import { middleTruncate } from '../../../lib/federationRuleSummary';
import { ago, type LocaleContext } from '../../../lib/numbers';
import {
  formatLimitCap,
  formatWindowSecs,
  LIMIT_KIND_LABEL,
} from '../../principals/LimitsEditor';
import { cx } from '../../ui/primitives';

export function countOf(count: number, one: string, many = `${one}s`): string {
  return `${count.toLocaleString()} ${count === 1 ? one : many}`;
}

/** How long ago a sign-in was. A server clock slightly ahead reads "just now". */
export function signInAgo(
  unixSecs: number,
  nowUnixSecs: number,
  context?: LocaleContext,
): string {
  return ago(Math.max(0, nowUnixSecs - unixSecs), context);
}

/** `1 hour`, `15 minutes`, `90 seconds`. */
export function durationWords(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return '…';
  if (secs % 3600 === 0) return countOf(secs / 3600, 'hour');
  if (secs % 60 === 0) return countOf(secs / 60, 'minute');
  return countOf(secs, 'second');
}

export const NAME_SOURCE_WORDS: Record<FederationJitNameSource, string> = {
  email: 'email address',
  email_local: 'email name, before the @',
  sub: 'subject',
};

const WINDOW_WORDS: Record<number, string> = {
  60: 'minute',
  3600: 'hour',
  86400: 'day',
  604800: 'week',
};

export function capWords(limit: FederationJitLimit): string {
  const cap = formatLimitCap(limit);
  if (limit.kind === 'concurrent') return `${cap} requests at once`;
  const amount =
    limit.kind === 'cost_usd'
      ? cap
      : `${cap} ${LIMIT_KIND_LABEL[limit.kind].toLowerCase()}`;
  const { window_secs } = limit;
  return `${amount} per ${WINDOW_WORDS[window_secs] ?? formatWindowSecs(window_secs)}`;
}

/** No condition at all: every token the provider signs is accepted. */
export function matchesEveryone(claims: FederationMatchClaims): boolean {
  return !(
    claims.sub_exact ||
    claims.sub_prefix ||
    claims.email ||
    claims.email_domain ||
    claims.groups_any?.length ||
    claims.audiences_any?.length ||
    Object.keys(claims.exact_claims ?? {}).length > 0
  );
}

/** Moves to the next line whole and breaks only when wider than the line. */
const WHOLE_CLASS = 'inline-block max-w-full [overflow-wrap:anywhere]';

/** The arrow stays on the line of what follows it. */
function Arrow() {
  return (
    <>
      <span className="sr-only"> becomes </span>
      <ArrowRight
        aria-hidden="true"
        strokeWidth={1.75}
        className="mr-2 ml-1 -mt-0.5 inline size-3.5 text-text-faint"
      />
    </>
  );
}

function Value({
  children,
  code,
  before,
  after,
}: {
  children: string;
  code?: boolean;
  /** Kept on the value's line. */
  before?: ReactNode;
  /** Punctuation that must stay on the value's line. */
  after?: string;
}) {
  return (
    <span className={WHOLE_CLASS}>
      {before}
      <span className={code ? 'font-mono text-[0.8125rem]' : 'font-medium'}>
        {middleTruncate(children, 40, 16)}
      </span>
      {after}
    </span>
  );
}

function either(values: readonly string[]): ReactNode {
  return values.map((value, index) => (
    <Fragment key={value}>
      {index === 0 ? '' : index === values.length - 1 ? ' or ' : ' '}
      <Value after={index < values.length - 2 ? ',' : undefined}>{value}</Value>
    </Fragment>
  ));
}

export function WhoWords({ claims }: { claims: FederationMatchClaims }) {
  const groups = claims.groups_any ?? [];
  const audiences = claims.audiences_any ?? [];
  const extra = Object.entries(claims.exact_claims ?? {});
  if (matchesEveryone(claims)) {
    return <>Anyone this identity provider signs in</>;
  }
  const byEmail = Boolean(claims.email || claims.email_domain);
  const subject = claims.sub_exact ? (
    <>
      subject <Value code>{claims.sub_exact}</Value>
    </>
  ) : claims.sub_prefix ? (
    <>
      any subject starting with <Value code>{claims.sub_prefix}</Value>
    </>
  ) : null;
  return (
    <>
      {claims.email ? (
        <Value>{claims.email}</Value>
      ) : claims.email_domain ? (
        <>
          Anyone at <Value>{`@${claims.email_domain}`}</Value>
        </>
      ) : subject ? (
        <span className="inline-block first-letter:uppercase">{subject}</span>
      ) : (
        'Anyone'
      )}
      {claims.email &&
      claims.email_domain &&
      !claims.email
        .toLowerCase()
        .endsWith(`@${claims.email_domain.toLowerCase()}`) ? (
        <>
          {' '}
          at <Value>{`@${claims.email_domain}`}</Value>
        </>
      ) : null}
      {groups.length > 0 ? <> in {either(groups)}</> : null}
      {byEmail && subject ? <> with {subject}</> : null}
      {audiences.length > 0 ? <> with audience {either(audiences)}</> : null}
      {extra.map(([claim, value], index) => (
        <Fragment key={claim}>
          {index === 0 && audiences.length === 0 ? ' with ' : ' and '}
          <Value code>{`${claim} = ${value}`}</Value>
        </Fragment>
      ))}
    </>
  );
}

export interface RuleSentenceProps {
  claims: FederationMatchClaims;
  mode: FederationMappingMode;
  /** Shared principal: its id, and its name once known. */
  targetId?: string | null;
  targetName?: string;
  /** The principal list is loaded and does not contain the target. */
  targetMissing?: boolean;
  /** Off inside forms, where leaving would lose the draft. */
  linkTarget?: boolean;
  template?: Pick<FederationJitTemplate, 'name_prefix' | 'name_source'> | null;
  ttlSecs: number;
  className?: string;
}

export function RuleSentence({
  claims,
  mode,
  targetId,
  targetName,
  targetMissing = false,
  linkTarget = false,
  template,
  ttlSecs,
  className,
}: RuleSentenceProps) {
  const source = template?.name_source;
  return (
    <p className={cx('max-w-[65ch] text-body text-text', className)}>
      <WhoWords claims={claims} />{' '}
      {mode === 'jit_human' ? (
        <>
          <span className={WHOLE_CLASS}>
            <Arrow />
            own principal,
          </span>
          {template?.name_prefix ? (
            <>
              {' '}
              prefix <Value after=",">{template.name_prefix}</Value>
            </>
          ) : null}
          {source && source !== 'email'
            ? ` named by ${NAME_SOURCE_WORDS[source]},`
            : null}
        </>
      ) : !targetId ? (
        <span className={WHOLE_CLASS}>
          <Arrow />
          shared principal …,
        </span>
      ) : targetName ? (
        linkTarget ? (
          <span className={WHOLE_CLASS}>
            <Arrow />
            <Link
              to="/principals"
              search={{ selectedId: targetId } as never}
              className={cx(
                'touch-target rounded-xs font-medium text-accent-text hover:underline',
                'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              )}
            >
              {targetName}
            </Link>
            ,
          </span>
        ) : (
          <Value before={<Arrow />} after=",">
            {targetName}
          </Value>
        )
      ) : (
        <>
          <Value
            code
            before={<Arrow />}
            after={targetMissing ? undefined : ','}
          >
            {targetId}
          </Value>
          {targetMissing ? (
            <span className="text-danger-text"> (deleted principal),</span>
          ) : null}
        </>
      )}{' '}
      <span className="whitespace-nowrap">{durationWords(ttlSecs)}</span>
    </p>
  );
}
