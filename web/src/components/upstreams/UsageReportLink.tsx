import { useQueryClient } from '@tanstack/react-query';
import { ArrowUpRight, Check, Circle } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import {
  type KeyUsageProvenance,
  type Upstream,
  wifRecheckFailureMessage,
} from '../../lib/api';
import { useWifRecheck } from '../../lib/queries';
import { CopyField } from '../kit/CopyField';
import { Button, buttonClassName, cx, Drawer, Hint } from '../ui/primitives';
import { WizardFacts } from './connect/parts';

/**
 * Workload identity upstreams at Anthropic serve requests with any rule scope,
 * but Anthropic's own usage figures need `org:admin` on the federation rule.
 * Until then the usage card shows cc-lb's estimate and what is left to set up.
 * The guide stays open beside the Console; checking stops when it closes.
 */

export const USAGE_REPORT_SCOPE = 'org:admin';
const CONSOLE_WORKLOAD_IDENTITY_URL =
  'https://platform.claude.com/keys/workload-identity';
const GUIDE_TITLE = 'Get Anthropic’s own usage figures';
/** Brisk usage refreshes after the scope lands, then the card's own cadence. */
const REPORT_WAIT_MS = 90_000;
const REPORT_REFRESH_MS = 4_000;
const REPORT_REFRESH_SLOW_MS = 30_000;

/** The usage card should nudge: Anthropic WIF, estimate only, scope missing. */
export function needsUsageReportScope(
  upstream: Pick<Upstream, 'kind' | 'credential_mode' | 'wif_config'>,
  provenance: KeyUsageProvenance | undefined,
): boolean {
  return (
    upstream.kind === 'anthropic_api_key' &&
    upstream.credential_mode === 'wif' &&
    upstream.wif_config?.exchange.kind === 'anthropic_rfc7523' &&
    provenance?.source === 'estimated' &&
    provenance.fix === 'role_insufficient'
  );
}

/** Setup steps from live facts only: requests, Admin role, rule scope. */
export function usageReportSetup(upstream: Pick<Upstream, 'wif_principal'>) {
  const principal = upstream.wif_principal;
  const admin = principal?.service_account?.organization_role === 'admin';
  const scope = (principal?.scopes ?? []).includes(USAGE_REPORT_SCOPE);
  const steps = [
    { done: true, label: 'Requests are served' },
    { done: admin, label: 'The service account has the Admin role' },
    {
      done: scope,
      label: 'The rule grants org:admin, needed for Anthropic’s own figures',
    },
  ];
  const done = steps.filter((s) => s.done).length;
  return { steps, done, total: steps.length, left: steps.length - done };
}

// ─── Card header: progress and action ────────────────────────────────────────

export function UsageReportSetupProgress({
  upstream,
}: {
  upstream: Pick<Upstream, 'wif_principal'>;
}) {
  if (!upstream.wif_principal) return null;
  const { steps, done, total } = usageReportSetup(upstream);
  return (
    <Hint
      openOnActivate
      label={
        <ul className="space-y-1 py-1">
          {steps.map(({ done: complete, label }) => {
            const Icon = complete ? Check : Circle;
            return (
              <li key={label} className="flex items-start gap-2">
                <Icon
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className={cx(
                    'mt-0.5 size-3.5 shrink-0',
                    complete ? 'text-traffic-success-text' : 'text-text-faint',
                  )}
                />
                <span>
                  <span className="sr-only">
                    {complete ? 'Done: ' : 'Left: '}
                  </span>
                  {label}
                </span>
              </li>
            );
          })}
        </ul>
      }
    >
      <button
        type="button"
        data-testid="usage-report-setup-progress"
        className="rounded-xs text-body-sm text-text-muted underline decoration-dotted underline-offset-4 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11"
      >
        {done} of {total} set up
      </button>
    </Hint>
  );
}

export function FinishUsageReportSetup({
  upstream,
  open,
  onOpen,
}: {
  upstream: Pick<Upstream, 'wif_principal'>;
  open: boolean;
  onOpen: () => void;
}) {
  const known = upstream.wif_principal != null;
  const { left } = usageReportSetup(upstream);
  return (
    <Button
      data-testid="usage-report-finish-setup"
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={onOpen}
    >
      {known
        ? `Get reported usage, ${left} ${left === 1 ? 'step' : 'steps'} left`
        : 'Get reported usage'}
    </Button>
  );
}

// ─── Live check ──────────────────────────────────────────────────────────────

function useElapsedSeconds(since: number | null): number | null {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (since === null) return;
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [since]);
  return since === null ? null : Math.max(0, Math.round((now - since) / 1000));
}

interface LinkCheck {
  exchange: { federation_rule_id: string; service_account_id: string } | null;
  serviceAccountName: string | null;
  role: string | null;
  /** Scopes on the token cc-lb last exchanged. */
  scopes: string[];
  hasScope: boolean;
  /** Scope present and Anthropic's report observed. */
  linked: boolean;
  lastCheckAt: number | null;
  checking: boolean;
  checkError: string | null;
  /** The first report is taking longer than ~90 s. */
  reportSlow: boolean;
  canRecheck: boolean;
  checkNow: () => void;
}

/**
 * Only an explicit check may exchange the saved credential. Once the scope
 * is observed, refresh usage until Anthropic sends its first report.
 */
function useUsageReportLinkCheck({
  active,
  upstream,
  provenance,
  canRecheck,
}: {
  active: boolean;
  upstream: Upstream;
  provenance: KeyUsageProvenance | undefined;
  canRecheck: boolean;
}): LinkCheck {
  const recheck = useWifRecheck();
  const qc = useQueryClient();
  const principal = upstream.wif_principal;
  const scopes = principal?.scopes ?? [];
  const role = principal?.service_account?.organization_role ?? null;
  const hasScope = scopes.includes(USAGE_REPORT_SCOPE);
  const roleReady = role === 'admin' || role === null;
  const readyForReport = hasScope && roleReady;
  const reported = provenance?.source === 'reported';

  const [lastCheckAt, setLastCheckAt] = useState<number | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [readySeenAt, setReadySeenAt] = useState<number | null>(null);
  const [reportSlow, setReportSlow] = useState(false);
  const inFlight = useRef<AbortController | null>(null);

  useEffect(() => {
    if (!active) return;
    setLastCheckAt(null);
    setCheckError(null);
    setReportSlow(false);
    return () => {
      inFlight.current?.abort();
      inFlight.current = null;
    };
  }, [active]);
  useEffect(() => {
    if (active && readyForReport) {
      setReadySeenAt((prev) => prev ?? Date.now());
    } else {
      setReadySeenAt(null);
      setReportSlow(false);
    }
  }, [active, readyForReport]);

  const checkNow = async () => {
    if (!active || !canRecheck || readyForReport || inFlight.current) return;
    const controller = new AbortController();
    const { signal } = controller;
    inFlight.current = controller;
    setCheckError(null);
    try {
      const result = await recheck.mutateAsync({ id: upstream.id, signal });
      if (signal.aborted) return;
      setCheckError(result === 'ok' ? null : wifRecheckFailureMessage(result));
    } catch (err) {
      if (signal.aborted) return;
      setCheckError(err instanceof Error ? err.message : 'Re-check failed');
    } finally {
      if (inFlight.current === controller) inFlight.current = null;
      if (!signal.aborted) setLastCheckAt(Date.now());
    }
  };

  // After both scope and Admin role land: refresh usage until a report is observed.
  useEffect(() => {
    if (!active || readySeenAt === null || reported) return;
    const refresh = window.setInterval(
      () => {
        if (document.visibilityState === 'hidden') return;
        void qc.invalidateQueries({
          queryKey: ['upstream-key-usage', upstream.id],
        });
      },
      reportSlow ? REPORT_REFRESH_SLOW_MS : REPORT_REFRESH_MS,
    );
    const slowDown = reportSlow
      ? undefined
      : window.setTimeout(
          () => setReportSlow(true),
          Math.max(0, readySeenAt + REPORT_WAIT_MS - Date.now()),
        );
    return () => {
      window.clearInterval(refresh);
      window.clearTimeout(slowDown);
    };
  }, [active, readySeenAt, reported, reportSlow, qc, upstream.id]);

  return {
    exchange:
      upstream.wif_config?.exchange.kind === 'anthropic_rfc7523'
        ? upstream.wif_config.exchange
        : null,
    serviceAccountName: principal?.service_account?.name ?? null,
    role,
    scopes,
    hasScope,
    linked: readyForReport && reported,
    lastCheckAt,
    checking: recheck.isPending,
    checkError,
    reportSlow,
    canRecheck,
    checkNow,
  };
}

// ─── Side panel ──────────────────────────────────────────────────────────────

function InstructionStep({
  number,
  title,
  children,
}: {
  number: number;
  title: ReactNode;
  children?: ReactNode;
}) {
  return (
    <li className="grid grid-cols-[1.5rem_minmax(0,1fr)] gap-x-3">
      <span
        aria-hidden="true"
        className="inline-flex size-6 items-center justify-center rounded-full bg-raise text-caption tabular-nums text-text-muted"
      >
        {number}
      </span>
      <div className="flex min-w-0 flex-col gap-3 pt-0.5">
        <p className="text-body text-text wrap-anywhere">{title}</p>
        {children}
      </div>
    </li>
  );
}

function Instructions({ check }: { check: LinkCheck }) {
  const current = [...new Set(check.scopes)].join(' ');
  const needsRole = check.role !== 'admin';
  return (
    <div className="flex flex-col gap-6 px-4 py-4 sm:px-6">
      <p className="max-w-[65ch] text-body text-text-muted">
        Usage is estimated by cc-lb now. With the{' '}
        <code className="font-mono text-[0.8125rem] text-text">
          {USAGE_REPORT_SCOPE}
        </code>{' '}
        scope, Anthropic reports its own usage and cost figures instead.
        Requests are not affected.
      </p>
      <a
        href={CONSOLE_WORKLOAD_IDENTITY_URL}
        target="_blank"
        rel="noopener noreferrer"
        className={cx(buttonClassName('primary'), 'w-fit')}
      >
        Open Anthropic Console
        <ArrowUpRight aria-hidden="true" strokeWidth={1.75} />
        <span className="sr-only"> (opens in a new tab)</span>
      </a>
      <ol className="flex flex-col gap-6">
        <InstructionStep
          number={1}
          title="Under Workload identity, open this federation rule."
        >
          {check.exchange ? (
            <CopyField
              label="Federation rule ID"
              value={check.exchange.federation_rule_id}
            />
          ) : null}
        </InstructionStep>
        {needsRole ? (
          <InstructionStep
            number={2}
            title={`Give ${check.serviceAccountName ?? 'the rule’s service account'} the Admin role.`}
          >
            {check.exchange ? (
              <CopyField
                label="Service account ID"
                value={check.exchange.service_account_id}
              />
            ) : null}
          </InstructionStep>
        ) : null}
        <InstructionStep
          number={needsRole ? 3 : 2}
          title="Add this scope to the ones the rule already has, then save."
        >
          {/* Only the addition: the rule may hold scopes this token lacks, so
              a full replacement line could drop them. */}
          <CopyField
            label="Scope to add"
            value={USAGE_REPORT_SCOPE}
            note={`Scopes on the last token: ${current || 'none seen'}`}
          />
        </InstructionStep>
      </ol>
    </div>
  );
}

function ListeningFooter({
  check,
  onClose,
}: {
  check: LinkCheck;
  onClose: () => void;
}) {
  const roleReady = check.role === 'admin' || check.role === null;
  const readyForReport = check.hasScope && roleReady;
  const waiting = check.canRecheck && !readyForReport;
  const sinceCheck = useElapsedSeconds(waiting ? check.lastCheckAt : null);
  const failed = waiting && check.checkError !== null;
  const status = check.linked
    ? 'Done. The Usage tab now shows Anthropic’s own figures.'
    : !check.canRecheck && !readyForReport
      ? 'Someone who may re-check upstreams has to verify the change.'
      : readyForReport
        ? check.reportSlow
          ? check.canRecheck
            ? 'The scope is there, but no report yet. It can take a few minutes. If it stays missing, Re-check on the Setup tab shows why.'
            : 'The scope is there, but no report yet. It can take a few minutes. If it stays missing, ask someone who may re-check upstreams.'
          : 'The scope is there. Waiting for Anthropic’s first report.'
        : check.hasScope && !roleReady
          ? 'The scope is there. The service account still needs the Admin role.'
          : check.checking
            ? 'Checking the saved workload identity…'
            : failed
              ? 'The check failed.'
              : check.lastCheckAt !== null
                ? 'The sign-in works, but the org:admin scope is not there yet.'
                : 'Saved it in the Console? Check whether it works.';

  return (
    <footer className="shrink-0 space-y-2 border-t border-subtle px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] sm:px-6">
      <p
        className="flex items-start gap-2 text-body text-text"
        aria-live="polite"
        data-testid="usage-link-status"
      >
        {check.linked ? (
          <Check
            aria-hidden="true"
            className="mt-0.5 size-4 shrink-0 text-traffic-success-text"
            strokeWidth={1.75}
          />
        ) : null}
        <span>{status}</span>
      </p>
      {failed ? (
        <p role="alert" className="text-body-sm text-warn-text">
          {check.checkError}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center justify-end gap-x-2 gap-y-1">
        {waiting && sinceCheck !== null ? (
          <span className="mr-auto text-body-sm text-text-faint tabular-nums">
            Last checked {sinceCheck === 0 ? 'just now' : `${sinceCheck}s ago`}
          </span>
        ) : null}
        {waiting ? (
          <Button loading={check.checking} onClick={check.checkNow}>
            Check now
          </Button>
        ) : null}
        <Button variant={check.linked ? 'primary' : 'ghost'} onClick={onClose}>
          {check.linked ? 'Done' : 'Set up later'}
        </Button>
      </div>
    </footer>
  );
}

function GuideBody({
  open,
  onOpenChange,
  upstream,
  provenance,
  canRecheck,
}: UsageReportLinkGuideProps) {
  const check = useUsageReportLinkCheck({
    active: open,
    upstream,
    provenance,
    canRecheck,
  });
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto">
        {check.linked ? (
          <div className="flex flex-col gap-4 px-4 py-4 sm:px-6">
            <p className="text-body text-text-muted">
              Usage and cost on the Usage tab are now Anthropic’s own figures.
            </p>
            <WizardFacts
              items={[
                ...(check.serviceAccountName
                  ? [
                      {
                        label: 'Service account',
                        value: check.serviceAccountName,
                      },
                    ]
                  : []),
                {
                  label: 'Scopes',
                  value: (
                    <span className="font-mono text-[0.8125rem] font-normal">
                      {[...new Set(check.scopes)].join(' ')}
                    </span>
                  ),
                },
              ]}
            />
          </div>
        ) : (
          <Instructions check={check} />
        )}
      </div>
      <ListeningFooter check={check} onClose={() => onOpenChange(false)} />
    </div>
  );
}

type UsageReportLinkGuideProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  upstream: Upstream;
  provenance: KeyUsageProvenance | undefined;
  canRecheck: boolean;
};

/**
 * Side panel kept open beside Claude Console: what to change (copyable
 * values) and a footer that checks until the scope lands and Anthropic's
 * first report is observed. Closing it stops everything.
 */
export function UsageReportLinkGuide(props: UsageReportLinkGuideProps) {
  return (
    <Drawer
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={GUIDE_TITLE}
      width="md"
      bodyScroll={false}
    >
      <GuideBody key={props.upstream.id} {...props} />
    </Drawer>
  );
}
