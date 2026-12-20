import { useQueryClient } from '@tanstack/react-query';
import {
  ArrowRight,
  ArrowUpRight,
  Check,
  Circle,
  Copy,
  Plus,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { KeyUsageProvenance, Upstream } from '../../lib/api';
import { useRecheckApiKey } from '../../lib/queries';
import { Button, buttonClassName, cx, Drawer, Hint } from '../ui/primitives';
import { copyText } from './connect/parts';

/**
 * Anthropic WIF upstreams serve requests with any rule scope, but Anthropic's
 * own usage figures need `org:admin` on the federation rule. Until then the
 * usage card shows cc-lb's estimate and presents the link as unfinished
 * setup ("Setup 2 of 3", "Finish setup · 1 left"): an honest head start
 * makes the last step feel worth finishing (endowed progress, Nunes & Drèze
 * 2006; goal gradient, Kivetz et al. 2006). The guide is a side panel the
 * operator keeps open beside Claude Console; its footer is the only live
 * element (Sentry's waiting-for-first-event pattern) and checking stops the
 * moment it closes.
 */

export const USAGE_REPORT_SCOPE = 'org:admin';
const CONSOLE_WORKLOAD_IDENTITY_URL =
  'https://platform.claude.com/keys/workload-identity';
const GUIDE_TITLE = 'Get Anthropic’s usage';
/** Re-check cadence while the guide is open: brisk at first, then gentler. */
const RECHECK_FAST_MS = 10_000;
const RECHECK_SLOW_MS = 30_000;
const RECHECK_FAST_FOR_MS = 5 * 60_000;
/** Past this, a missing scope gets a "did you save?" hint. */
const STILL_WAITING_MS = 2 * 60_000;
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
    { done: admin, label: 'Service account is Admin' },
    {
      done: scope,
      label: 'Rule grants org:admin — needed for Anthropic’s usage',
    },
  ];
  const done = steps.filter((s) => s.done).length;
  return { steps, done, total: steps.length, left: steps.length - done };
}

// ─── Card header: progress pill + action ─────────────────────────────────────

/** The attention cue plays once per page load, not on every re-render. */
let pulsed = false;
function pulseOnce(segment: HTMLSpanElement | null) {
  if (segment && !pulsed) {
    pulsed = true;
    segment.dataset.pulse = '';
  }
}

export function UsageReportSetupProgress({
  upstream,
}: {
  upstream: Pick<Upstream, 'wif_principal'>;
}) {
  if (!upstream.wif_principal) return null;
  const { steps, done, total } = usageReportSetup(upstream);
  const firstOpen = steps.findIndex((s) => !s.done);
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
                    'mt-0.5 size-3 shrink-0',
                    complete ? 'text-traffic-success-text' : 'text-accent-text',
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
      <span
        tabIndex={0}
        data-testid="usage-report-setup-progress"
        className="inline-flex shrink-0 items-center rounded-full focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-md:min-h-10"
      >
        <span className="inline-flex items-center gap-1.5 whitespace-nowrap rounded-full bg-overlay-5 px-2 py-0.5 text-caption font-medium text-text">
          <span aria-hidden="true" className="inline-flex shrink-0 gap-0.5">
            {steps.map(({ done: complete, label }, i) => (
              <span
                key={label}
                ref={i === firstOpen ? pulseOnce : undefined}
                className={cx(
                  'usage-setup-segment h-1.5 w-2.5 rounded-full',
                  complete
                    ? 'bg-traffic-success'
                    : 'border border-dashed border-accent-text',
                )}
              />
            ))}
          </span>
          Setup {done} of {total}
        </span>
      </span>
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
      size="sm"
      data-testid="usage-report-finish-setup"
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={onOpen}
    >
      {known ? `Get reported usage · ${left} left` : 'Get reported usage'}
    </Button>
  );
}

// ─── Live check ──────────────────────────────────────────────────────────────

function CopyValue({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const id = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(id);
  }, [copied]);
  return (
    <button
      type="button"
      aria-label={copied ? `${label} copied` : `Copy ${label}`}
      onClick={() => {
        void copyText(value).then((ok) => {
          if (ok) setCopied(true);
          else toast.error(`Could not copy the ${label}`);
        });
      }}
      className="inline-flex max-w-full items-center gap-1.5 rounded-sm bg-overlay-3 px-1.5 py-0.5 font-mono text-data text-text hover:bg-overlay-5 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent max-md:min-h-11"
    >
      <span className="min-w-0 break-all">{value}</span>
      {copied ? (
        <Check
          aria-hidden="true"
          className="size-3.5 shrink-0 text-traffic-success-text"
        />
      ) : (
        <Copy
          aria-hidden="true"
          className="size-3.5 shrink-0 text-text-faint"
        />
      )}
    </button>
  );
}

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
  /** Re-check right away (restarts the cadence). */
  checkNow: () => void;
}

/**
 * While `active`, re-check the upstream (the WIF section's Re-check) every
 * 10 s for the first 5 min, then every 30 s, until the token carries
 * `org:admin`; then refresh usage until Anthropic's first report is
 * observed. Inactive means nothing runs; a hidden tab pauses both loops.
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
  const recheck = useRecheckApiKey();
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
  const [nonce, setNonce] = useState(0);
  const openedAt = useRef(Date.now());

  useEffect(() => {
    if (!active) return;
    openedAt.current = Date.now();
    setLastCheckAt(null);
    setCheckError(null);
    setReportSlow(false);
  }, [active]);
  useEffect(() => {
    if (active && readyForReport && readySeenAt === null)
      setReadySeenAt(Date.now());
    if (!readyForReport && readySeenAt !== null) setReadySeenAt(null);
  }, [active, readyForReport, readySeenAt]);

  // Re-check while open, permitted, and either scope or Admin role is still missing.
  // `nonce` restarts the loop at once for Check now.
  const mutate = recheck.mutateAsync;
  // biome-ignore lint/correctness/useExhaustiveDependencies: nonce restarts the loop
  useEffect(() => {
    if (!active || !canRecheck || readyForReport) return;
    let cancelled = false;
    let timer: number | undefined;
    const run = async () => {
      if (cancelled) return;
      if (document.visibilityState === 'hidden') {
        timer = window.setTimeout(run, 1000);
        return;
      }
      try {
        const res = await mutate(upstream.id);
        if (cancelled) return;
        setCheckError(
          res.verdict === 'ok'
            ? null
            : (res.detail ?? `Re-check reported ${res.verdict}`),
        );
      } catch (err) {
        if (cancelled) return;
        setCheckError(err instanceof Error ? err.message : 'Re-check failed');
      }
      setLastCheckAt(Date.now());
      const fast = Date.now() - openedAt.current < RECHECK_FAST_FOR_MS;
      timer = window.setTimeout(run, fast ? RECHECK_FAST_MS : RECHECK_SLOW_MS);
    };
    void run();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [active, canRecheck, readyForReport, mutate, upstream.id, nonce]);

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
    checkNow: () => setNonce((n) => n + 1),
  };
}

// ─── Side panel ──────────────────────────────────────────────────────────────

function Instructions({ check }: { check: LinkCheck }) {
  const current = [...new Set(check.scopes)].join(' ');
  const codeCls =
    'rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data text-text';
  return (
    <div className="space-y-6 p-4 sm:p-6">
      <p className="text-body-sm text-text-muted">
        Requests already work; grant{' '}
        <code className={codeCls}>{USAGE_REPORT_SCOPE}</code> to get Anthropic’s
        usage and cost reports.
      </p>

      <section className="space-y-2">
        <h3 className="text-label font-medium text-text">What changes</h3>
        <div className="grid grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-3 rounded-sm bg-overlay-3 p-3 text-body-sm">
          <div>
            <p className="font-medium text-text">Estimated</p>
            <p className="text-text-muted">by cc-lb</p>
          </div>
          <ArrowRight
            aria-hidden="true"
            className="size-4 text-text-muted"
            strokeWidth={1.75}
          />
          <div>
            <p className="font-medium text-text">Reported</p>
            <p className="text-text-muted">by Anthropic</p>
          </div>
        </div>
      </section>

      <section className="space-y-3 border-t border-subtle pt-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-label font-medium text-text">
            In Anthropic Console
          </h3>
          <a
            href={CONSOLE_WORKLOAD_IDENTITY_URL}
            target="_blank"
            rel="noopener noreferrer"
            className={buttonClassName('primary', 'sm')}
          >
            Open Anthropic Console → Workload identity
            <ArrowUpRight
              aria-hidden="true"
              className="size-3.5"
              strokeWidth={1.75}
            />
            <span className="sr-only"> (opens in a new tab)</span>
          </a>
        </div>
        <ol className="list-decimal space-y-4 pl-5 text-body-sm text-text marker:text-text-faint">
          <li className="space-y-2">
            <p>
              In Anthropic Console → Workload identity, open this federation
              rule’s detail page.
            </p>
            {check.exchange ? (
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-caption text-text-faint">Rule ID</span>
                <CopyValue
                  value={check.exchange.federation_rule_id}
                  label="federation rule ID"
                />
              </div>
            ) : null}
          </li>
          {check.role !== 'admin' ? (
            <li className="space-y-2">
              <p className="wrap-anywhere">
                Make {check.serviceAccountName ?? 'the rule’s service account'}{' '}
                an Admin.
              </p>
              {check.exchange ? (
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-caption text-text-faint">
                    Service account ID
                  </span>
                  <CopyValue
                    value={check.exchange.service_account_id}
                    label="service account ID"
                  />
                </div>
              ) : null}
            </li>
          ) : null}
          <li className="space-y-2">
            <p>
              Edit the rule’s OAuth scope: add{' '}
              <code className={codeCls}>{USAGE_REPORT_SCOPE}</code> to the
              scopes it already has, then save.
            </p>
            <dl className="space-y-2 rounded-sm bg-overlay-3 p-3">
              <div className="space-y-1">
                <dt className="text-caption text-text-muted">
                  Scopes on last token
                </dt>
                <dd className="wrap-anywhere font-mono text-data text-text">
                  {current || 'None observed'}
                </dd>
              </div>
              <div className="space-y-1 border-t border-subtle pt-2">
                <dt className="flex items-center gap-1 text-caption text-accent-text">
                  <Plus
                    aria-hidden="true"
                    className="size-3"
                    strokeWidth={1.75}
                  />
                  Add
                </dt>
                <dd>
                  {/* Only the addition: the rule may hold scopes this token
                      lacks, so a full replacement line could drop them. */}
                  <CopyValue value={USAGE_REPORT_SCOPE} label="scope to add" />
                </dd>
              </div>
            </dl>
          </li>
        </ol>
      </section>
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
  const [openedAt] = useState(Date.now);
  const roleReady = check.role === 'admin' || check.role === null;
  const readyForReport = check.hasScope && roleReady;
  const waiting = check.canRecheck && !readyForReport;
  const sinceOpen = useElapsedSeconds(waiting ? openedAt : null);
  const sinceCheck = useElapsedSeconds(waiting ? check.lastCheckAt : null);
  const failed = waiting && check.checkError !== null;
  const status = check.linked
    ? 'Reported — the usage card now shows Anthropic’s figures.'
    : !check.canRecheck && !readyForReport
      ? 'Ask someone with Re-check access to verify the change.'
      : readyForReport
        ? check.reportSlow
          ? check.canRecheck
            ? 'org:admin found · no report yet. It can take a few minutes; if it stays missing, Re-check in the Upstream workload identity section shows why.'
            : 'org:admin found · no report yet. It can take a few minutes; if it stays missing, ask someone with Re-check access to look.'
          : 'org:admin found · waiting for Anthropic’s first report'
        : check.hasScope && !roleReady
          ? 'org:admin found · waiting for Admin role on service account'
          : failed
            ? 'Could not verify the latest token. Retrying.'
            : sinceOpen !== null && sinceOpen * 1000 >= STILL_WAITING_MS
              ? 'Still waiting — make sure you saved the rule’s OAuth scope and service account role.'
              : 'Waiting for org:admin on a new token';

  return (
    <footer className="shrink-0 space-y-2 border-t border-subtle bg-panel px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] sm:px-6">
      <p
        className="flex items-start gap-2 text-body-sm font-medium"
        aria-live="polite"
        data-testid="usage-link-status"
      >
        {check.linked ? (
          <span className="usage-link-confirm inline-flex size-5 shrink-0 items-center justify-center rounded-full bg-traffic-success/15 text-traffic-success-text">
            <Check aria-hidden="true" className="size-3.5" strokeWidth={1.75} />
          </span>
        ) : check.canRecheck || readyForReport ? (
          <span
            aria-hidden="true"
            className="usage-link-listen mt-1.5 size-2 shrink-0 rounded-full bg-accent"
          />
        ) : null}
        <span>{status}</span>
      </p>
      {failed ? (
        <p role="alert" className="text-caption text-warn-text">
          {check.checkError}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center justify-end gap-x-2 gap-y-1">
        {waiting ? (
          <span className="mr-auto text-caption text-text-muted tabular-nums">
            Auto-checking every 10s
            {sinceCheck !== null
              ? ` · Last checked ${sinceCheck === 0 ? 'just now' : `${sinceCheck}s ago`}`
              : ''}
          </span>
        ) : null}
        {waiting ? (
          <Button size="sm" loading={check.checking} onClick={check.checkNow}>
            Check now
          </Button>
        ) : null}
        <Button
          size="sm"
          variant={check.linked ? 'primary' : 'ghost'}
          onClick={onClose}
        >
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
          <div className="space-y-4 p-4 sm:p-6">
            <div className="rounded-sm bg-overlay-3 p-4 space-y-2">
              <div className="flex items-center gap-2 text-body-sm font-medium text-text">
                <Check
                  aria-hidden="true"
                  className="size-4 shrink-0 text-traffic-success-text"
                  strokeWidth={1.75}
                />
                Reported usage is enabled
              </div>
              <p className="text-body-sm text-text-muted">
                The Anthropic Console federation token now includes{' '}
                <code className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data text-text">
                  {USAGE_REPORT_SCOPE}
                </code>{' '}
                and the usage card displays Anthropic’s reported figures.
              </p>
              <dl className="grid grid-cols-1 gap-2 border-t border-subtle pt-3 text-caption">
                {check.serviceAccountName ? (
                  <div className="flex items-center justify-between gap-2">
                    <dt className="text-text-faint">Service account</dt>
                    <dd className="text-text">{check.serviceAccountName}</dd>
                  </div>
                ) : null}
                <div className="flex items-center justify-between gap-2">
                  <dt className="text-text-faint">Scopes</dt>
                  <dd className="font-mono text-data text-text">
                    {[...new Set(check.scopes)].join(' ')}
                  </dd>
                </div>
              </dl>
            </div>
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
