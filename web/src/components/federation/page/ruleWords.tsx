// A rule said as a sentence: who signs in, what they become, for how long.
import { Link } from '@tanstack/react-router';
import { ArrowRight } from 'lucide-react';
import { Fragment, type ReactNode } from 'react';
import type {
  FederationExternalIdentity,
  FederationJitNameSource,
  FederationJitTemplate,
  FederationMappingMode,
  FederationMatchClaims,
} from '../../../lib/api';
import { middleTruncate } from '../../../lib/federationRuleSummary';
import {
  ago,
  exact,
  type LocaleContext,
  type Numbers,
  useNumbers,
} from '../../../lib/numbers';
import { capSentence } from '../../principals/page/model';
import { cx } from '../../ui/primitives';

export function countOf(
  count: number,
  one: string,
  context?: LocaleContext,
): string {
  return `${exact(count, context)} ${one}${count === 1 ? '' : 's'}`;
}

/** How long ago a sign-in was. A server clock slightly ahead reads "just now". */
export function signInAgo(
  unixSecs: number,
  nowUnixSecs: number,
  context?: LocaleContext,
): string {
  return ago(Math.max(0, nowUnixSecs - unixSecs), context);
}

/** "3 people or workloads signed in this way, the last 8 min ago." */
export function usageSentence(
  identities: readonly FederationExternalIdentity[] | null,
  capped: boolean,
  nowUnixSecs: number,
  context?: LocaleContext,
): string {
  if (!identities) return 'Who signed in this way could not be loaded.';
  if (identities.length === 0) {
    return capped
      ? 'No sign-in through it is among the 200 latest identities.'
      : 'Nobody is linked through it yet.';
  }
  const last = Math.max(...identities.map((item) => item.last_seen_unix_secs));
  const count = exact(identities.length, context);
  const noun = identities.length === 1 && !capped ? 'identity' : 'identities';
  return `${capped ? 'At least ' : ''}${count} linked ${noun} signed in through it, the last ${signInAgo(last, nowUnixSecs, context)}.`;
}

/** `1 hour`, `15 minutes`, `90 seconds`. */
export function durationWords(secs: number, context?: LocaleContext): string {
  if (!Number.isFinite(secs) || secs <= 0) return '…';
  if (secs % 3600 === 0) return countOf(secs / 3600, 'hour', context);
  if (secs % 60 === 0) return countOf(secs / 60, 'minute', context);
  return countOf(secs, 'second', context);
}

export const NAME_SOURCE_WORDS: Record<FederationJitNameSource, string> = {
  email: 'email address',
  email_local: 'email name, before the @',
  sub: 'subject',
};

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

/** What the sentence leaves out: the limits, and what is risky about it. */
export function ruleNotes(
  claims: FederationMatchClaims,
  template: FederationJitTemplate | null | undefined,
  numbers: Numbers,
): { limits: string; warnings: string } {
  const caps = template?.default_limits ?? [];
  return {
    limits: [
      template?.allowed_models.length ? 'limited models' : null,
      template?.allowed_upstreams.length ? 'limited upstreams' : null,
      caps.length === 1 && caps[0]
        ? `capped at ${capSentence(caps[0], numbers)}`
        : caps.length > 1
          ? countOf(caps.length, 'cap', numbers.context)
          : null,
    ]
      .filter(Boolean)
      .join(', '),
    warnings: [
      matchesEveryone(claims) ? 'Lets in every valid token' : null,
      claims.allow_unverified_email ? 'Accepts unverified email' : null,
    ]
      .filter(Boolean)
      .join('. '),
  };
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
  const { context } = useNumbers();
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
      <span className="whitespace-nowrap">
        token lasts {durationWords(ttlSecs, context)}
      </span>
    </p>
  );
}
