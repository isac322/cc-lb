import { useQueryClient } from '@tanstack/react-query';
import { Check, Copy } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { KeyUsageProvenance, Upstream } from '../../lib/api';
import { useRecheckApiKey } from '../../lib/queries';
import { Badge, Button, cx, Hint, Modal } from '../ui/primitives';
import { ConsoleLink, copyText } from './connect/parts';

/**
 * Anthropic WIF upstreams serve requests with any rule scope, but Anthropic's
 * own usage figures need `org:admin` on the federation rule. Until then the
 * usage card shows cc-lb's estimate and offers this flow: a short guide, then
 * a last step that re-checks the rule while it stays open.
 */

export const USAGE_REPORT_SCOPE = 'org:admin';
const CONSOLE_WORKLOAD_IDENTITY_URL =
  'https://platform.claude.com/keys/workload-identity';
/** Re-check cadence on the last step: brisk at first, then gentler. */
const RECHECK_FAST_MS = 10_000;
const RECHECK_SLOW_MS = 30_000;
const RECHECK_FAST_FOR_MS = 5 * 60_000;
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

// ─── Header chip ─────────────────────────────────────────────────────────────

/**
 * Two lanes between cc-lb and Anthropic: requests go out (solid), usage
 * reports would come back (dashed until linked). The chip and the guide's
 * last step draw the same picture at different sizes.
 */
function LinkGlyph() {
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 28 10"
      className="h-2.5 w-7 shrink-0 overflow-visible"
    >
      <line
        x1="3"
        y1="5"
        x2="14"
        y2="5"
        strokeWidth="1.5"
        className="stroke-traffic-success"
      />
      <line
        x1="14"
        y1="5"
        x2="25"
        y2="5"
        strokeWidth="1.5"
        strokeDasharray="2 2"
        className="stroke-border-strong"
      />
      <circle cx="3" cy="5" r="2.25" className="fill-traffic-success" />
      <circle
        cx="25"
        cy="5"
        r="2.25"
        strokeWidth="1.25"
        className="fill-bg-sub stroke-border-strong"
      />
    </svg>
  );
}

export function UsageReportLinkChip({
  onOpen,
  guideOpen,
}: {
  onOpen: () => void;
  /** The guide is up: drop the hint so it never floats over the dialog. */
  guideOpen: boolean;
}) {
  return (
    <Hint
      label={
        guideOpen ? null : (
          <span className="block max-w-72 whitespace-normal leading-5">
            Requests are served. Anthropic&apos;s usage reports aren&apos;t
            linked, so these figures are cc-lb&apos;s estimate. Add{' '}
            <code className="font-mono">{USAGE_REPORT_SCOPE}</code> to the
            federation rule to link them.
          </span>
        )
      }
      stopClickPropagation
    >
      <button
        type="button"
        data-testid="usage-report-link-chip"
        onClick={onOpen}
        className={cx(
          'inline-flex h-6 items-center gap-1.5 rounded-sm border border-dashed border-border-strong px-2',
          'text-caption font-medium text-text-muted transition-colors',
          'hover:border-accent hover:text-text',
          'focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
        )}
      >
        <LinkGlyph />
        Estimated
        <span className="text-accent-text">· Link reports</span>
      </button>
    </Hint>
  );
}

// ─── Guide ───────────────────────────────────────────────────────────────────

const STEPS = [
  'What changes',
  'Service account role',
  'Federation rule scope',
  'Confirm',
] as const;

/** `delayed`: the scope is in, but the first report hasn't arrived yet. */
type LinkPhase = 'waiting' | 'fetching' | 'delayed' | 'linked';

function CopyValue({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const id = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(id);
  }, [copied]);
  return (
    <span className="inline-flex max-w-full items-center gap-1 rounded-sm bg-overlay-3 py-0.5 pl-1.5 pr-0.5">
      <code className="min-w-0 break-all font-mono text-data text-text">
        {value}
      </code>
      <button
        type="button"
        aria-label={copied ? `${label} copied` : `Copy ${label}`}
        onClick={() => {
          void copyText(value).then((ok) => {
            if (ok) setCopied(true);
            else
              toast.error(`Could not copy the ${label} — select it and copy.`);
          });
        }}
        className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sm text-text-faint hover:bg-overlay-5 hover:text-text focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent max-md:h-11 max-md:w-11"
      >
        {copied ? (
          <Check
            aria-hidden="true"
            className="h-3.5 w-3.5 text-traffic-success-text"
          />
        ) : (
          <Copy aria-hidden="true" className="h-3.5 w-3.5" />
        )}
      </button>
    </span>
  );
}

function StepMeter({ step }: { step: number }) {
  return (
    <ol aria-label="Progress" className="mb-4 grid grid-cols-4 gap-1.5">
      {STEPS.map((name, index) => (
        <li
          key={name}
          aria-current={index === step ? 'step' : undefined}
          className={cx(
            'h-1 rounded-full transition-colors duration-200',
            index <= step ? 'bg-accent' : 'bg-progress-track',
          )}
        >
          <span className="sr-only">{name}</span>
        </li>
      ))}
    </ol>
  );
}

/** The guide's last-step picture: requests lane solid, reports lane linking. */
function LinkDiagram({ phase }: { phase: LinkPhase }) {
  const linked = phase === 'linked';
  return (
    <svg
      role="img"
      aria-label={
        linked
          ? 'Requests and usage reports both linked'
          : 'Requests linked; usage reports not linked yet'
      }
      viewBox="0 0 340 100"
      className="h-auto w-full max-w-[22rem]"
      data-phase={phase}
    >
      {/* Requests lane: cc-lb → Anthropic */}
      <line
        x1="68"
        y1="34"
        x2="268"
        y2="34"
        strokeWidth="2"
        className="stroke-traffic-success"
      />
      <text
        x="168"
        y="26"
        textAnchor="middle"
        className="fill-text-muted text-caption"
      >
        Requests
      </text>
      {/* Reports lane: Anthropic → cc-lb */}
      <line
        x1="268"
        y1="62"
        x2="68"
        y2="62"
        strokeWidth="2"
        strokeDasharray="5 5"
        className={cx(
          'stroke-border-strong',
          phase !== 'linked' && 'usage-link-flow',
        )}
      />
      {linked ? (
        <line
          x1="268"
          y1="62"
          x2="68"
          y2="62"
          strokeWidth="2"
          pathLength={1}
          className="usage-link-draw stroke-traffic-success"
        />
      ) : null}
      <text
        x="168"
        y="92"
        textAnchor="middle"
        className={cx(
          'text-caption',
          linked ? 'fill-traffic-success-text' : 'fill-text-faint',
        )}
      >
        Usage reports
      </text>
      {/* Nodes */}
      <g>
        <rect
          x="4"
          y="22"
          width="64"
          height="52"
          rx="6"
          strokeWidth="1"
          className="fill-panel stroke-subtle-strong"
        />
        <text
          x="36"
          y="52"
          textAnchor="middle"
          className="fill-text text-caption font-medium"
        >
          cc-lb
        </text>
      </g>
      <g>
        <rect
          x="268"
          y="22"
          width="68"
          height="52"
          rx="6"
          strokeWidth="1"
          className={cx(
            'fill-panel',
            linked ? 'stroke-traffic-success' : 'stroke-subtle-strong',
          )}
        />
        <text
          x="302"
          y="52"
          textAnchor="middle"
          className="fill-text text-caption font-medium"
        >
          Anthropic
        </text>
      </g>
      {linked ? (
        <g className="usage-link-pop">
          <circle cx="168" cy="62" r="11" className="fill-traffic-success" />
          <path
            d="M162.5 62.2l3.6 3.6 7.4-7.6"
            fill="none"
            strokeWidth="2.25"
            strokeLinecap="round"
            strokeLinejoin="round"
            pathLength={1}
            className="usage-link-tick stroke-bg-sub"
          />
        </g>
      ) : null}
    </svg>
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

export function UsageReportLinkGuide({
  open,
  onOpenChange,
  upstream,
  provenance,
  canRecheck,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  upstream: Upstream;
  provenance: KeyUsageProvenance | undefined;
  canRecheck: boolean;
}) {
  const [step, setStep] = useState(0);
  const [settled, setSettled] = useState(false);
  // Reopening starts over: the guide is a fresh walk-through each time.
  useEffect(() => {
    if (open) {
      setStep(0);
      setSettled(false);
    }
  }, [open]);

  const exchange =
    upstream.wif_config?.exchange.kind === 'anthropic_rfc7523'
      ? upstream.wif_config.exchange
      : null;
  const principal = upstream.wif_principal;
  const scopes = principal?.scopes ?? [];
  const hasScope = scopes.includes(USAGE_REPORT_SCOPE);
  const role = principal?.service_account?.organization_role ?? null;
  const last = STEPS.length - 1;

  return (
    <Modal
      open={open}
      onOpenChange={(next) => onOpenChange(next)}
      title="Link Anthropic usage reports"
      description={`Step ${step + 1} of ${STEPS.length} · ${STEPS[step]}`}
      scrollResetKey={step}
      footer={
        step === last ? (
          settled ? (
            <Button variant="primary" onClick={() => onOpenChange(false)}>
              Done
            </Button>
          ) : (
            <>
              <Button variant="ghost" onClick={() => setStep(step - 1)}>
                Back
              </Button>
              <Button onClick={() => onOpenChange(false)}>Stop waiting</Button>
            </>
          )
        ) : (
          <>
            {step > 0 ? (
              <Button variant="ghost" onClick={() => setStep(step - 1)}>
                Back
              </Button>
            ) : null}
            <Button variant="primary" onClick={() => setStep(step + 1)}>
              {step === last - 1 ? 'I updated the rule' : 'Next'}
            </Button>
          </>
        )
      }
    >
      <StepMeter step={step} />
      {step === 0 ? (
        <div className="space-y-4 text-body-sm text-text-muted">
          <p className="text-text">
            Requests already go through this upstream. Linking reports swaps
            cc-lb&apos;s estimate for Anthropic&apos;s own figures.
          </p>
          <dl className="grid gap-3 md:grid-cols-2">
            <div className="rounded-md border border-dashed border-border-strong p-3">
              <dt className="text-caption font-medium text-text-faint">
                Now · Estimated
              </dt>
              <dd className="mt-1">
                Traffic that went through cc-lb, priced at list price.
              </dd>
            </div>
            <div className="rounded-md border border-subtle-strong p-3">
              <dt className="text-caption font-medium text-traffic-success-text">
                Linked · Reported
              </dt>
              <dd className="mt-1">
                Anthropic&apos;s figures for this service account, including
                traffic outside cc-lb. Updated about every 5 min.
              </dd>
            </div>
          </dl>
          <p>
            Reports need the{' '}
            <code className="font-mono text-text">{USAGE_REPORT_SCOPE}</code>{' '}
            scope on the federation rule. It opens the whole Admin API to the
            token; cc-lb only reads usage reports and the names of the service
            account, organization and workspace. The token stays in cc-lb&apos;s
            memory.
          </p>
        </div>
      ) : null}
      {step === 1 ? (
        <div className="space-y-4 text-body-sm text-text-muted">
          <p className="text-text">
            Anthropic grants{' '}
            <code className="font-mono">{USAGE_REPORT_SCOPE}</code> only to a
            service account with the Admin organization role.
          </p>
          <div className="flex flex-wrap items-center gap-2">
            <span>Service account</span>
            <span className="text-text">
              {principal?.service_account?.name ?? 'this upstream’s'}
            </span>
            {exchange ? (
              <CopyValue
                value={exchange.service_account_id}
                label="service account ID"
              />
            ) : null}
            {role ? (
              <Badge tone={role === 'admin' ? 'ok' : 'warn'}>
                {role === 'admin' ? 'Admin already' : `Role: ${role}`}
              </Badge>
            ) : null}
          </div>
          {role === 'admin' ? (
            <p>Nothing to change here.</p>
          ) : (
            <p>
              In the Claude Console, open <strong>Workload identity</strong>,
              find this service account and set its organization role to{' '}
              <strong className="text-text">Admin</strong>.{' '}
              <ConsoleLink href={CONSOLE_WORKLOAD_IDENTITY_URL}>
                Open Workload identity
              </ConsoleLink>
            </p>
          )}
        </div>
      ) : null}
      {step === 2 ? (
        <div className="space-y-4 text-body-sm text-text-muted">
          <p className="text-text">
            Add <code className="font-mono">{USAGE_REPORT_SCOPE}</code> to the
            rule&apos;s OAuth scope. Keep every scope already there; requests
            use them.
          </p>
          <ol className="list-decimal space-y-3 pl-5 marker:text-text-faint">
            <li>
              <ConsoleLink href={CONSOLE_WORKLOAD_IDENTITY_URL}>
                Open Workload identity
              </ConsoleLink>{' '}
              in the Claude Console.
            </li>
            <li className="space-y-1.5">
              <span className="block">Open this federation rule:</span>
              {exchange ? (
                <CopyValue
                  value={exchange.federation_rule_id}
                  label="federation rule ID"
                />
              ) : null}
            </li>
            <li className="space-y-1.5">
              <span className="block">Add this to its OAuth scope:</span>
              <CopyValue value={USAGE_REPORT_SCOPE} label="scope" />
            </li>
          </ol>
          <p>
            cc-lb last saw{' '}
            {scopes.length ? (
              scopes.map((scope) => (
                <Badge key={scope} tone="mono">
                  {scope}
                </Badge>
              ))
            ) : (
              <span className="text-text">no scope cc-lb could read</span>
            )}{' '}
            on this upstream&apos;s token; the rule itself may hold more. Tokens
            cc-lb already holds keep working until they expire.
          </p>
        </div>
      ) : null}
      {step === last ? (
        <LinkWatch
          open={open}
          upstream={upstream}
          provenance={provenance}
          canRecheck={canRecheck}
          hasScope={hasScope}
          scopes={scopes}
          onSettled={() => setSettled(true)}
        />
      ) : null}
    </Modal>
  );
}

/**
 * The last step. While it is on screen it re-checks the rule (the same
 * Re-check the WIF section runs) until the minted token carries the scope,
 * then refreshes the usage card until Anthropic's first report lands.
 * Closing the guide stops everything; a hidden tab pauses the checks.
 */
function LinkWatch({
  open,
  upstream,
  provenance,
  canRecheck,
  hasScope,
  scopes,
  onSettled,
}: {
  open: boolean;
  upstream: Upstream;
  provenance: KeyUsageProvenance | undefined;
  canRecheck: boolean;
  hasScope: boolean;
  scopes: readonly string[];
  /** The scope is in: linked, or granted with the first report pending. */
  onSettled: () => void;
}) {
  const recheck = useRecheckApiKey();
  const qc = useQueryClient();
  const reported = provenance?.source === 'reported';
  const [lastCheckAt, setLastCheckAt] = useState<number | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [scopeSeenAt, setScopeSeenAt] = useState<number | null>(
    hasScope ? Date.now() : null,
  );
  const [reportTimedOut, setReportTimedOut] = useState(false);
  const startedAt = useRef(Date.now());
  const elapsed = useElapsedSeconds(lastCheckAt);

  useEffect(() => {
    if (hasScope && scopeSeenAt === null) setScopeSeenAt(Date.now());
  }, [hasScope, scopeSeenAt]);

  const phase: LinkPhase = !hasScope
    ? 'waiting'
    : reported
      ? 'linked'
      : reportTimedOut
        ? 'delayed'
        : 'fetching';
  useEffect(() => {
    if (phase === 'linked' || phase === 'delayed') onSettled();
  }, [phase, onSettled]);

  // Re-check loop: only while open, permitted, and the scope is still missing.
  const mutate = recheck.mutateAsync;
  useEffect(() => {
    if (!open || !canRecheck || hasScope) return;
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
      const fast = Date.now() - startedAt.current < RECHECK_FAST_FOR_MS;
      timer = window.setTimeout(run, fast ? RECHECK_FAST_MS : RECHECK_SLOW_MS);
    };
    void run();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, canRecheck, hasScope, mutate, upstream.id]);

  // After the scope lands: refresh the usage card until the first report.
  // Success waits for a report actually observed; a slow one only slows
  // the refresh and says so.
  useEffect(() => {
    if (!open || scopeSeenAt === null || reported) return;
    const refresh = window.setInterval(
      () => {
        void qc.invalidateQueries({
          queryKey: ['upstream-key-usage', upstream.id],
        });
      },
      reportTimedOut ? REPORT_REFRESH_SLOW_MS : REPORT_REFRESH_MS,
    );
    const slowDown = reportTimedOut
      ? undefined
      : window.setTimeout(
          () => setReportTimedOut(true),
          Math.max(0, scopeSeenAt + REPORT_WAIT_MS - Date.now()),
        );
    return () => {
      window.clearInterval(refresh);
      window.clearTimeout(slowDown);
    };
  }, [open, scopeSeenAt, reported, reportTimedOut, qc, upstream.id]);

  const statusLine =
    phase === 'linked'
      ? null
      : phase === 'fetching' || phase === 'delayed'
        ? `${USAGE_REPORT_SCOPE} granted. Checking for Anthropic’s first report…`
        : !canRecheck
          ? null
          : recheck.isPending && lastCheckAt === null
            ? 'Checking the rule…'
            : elapsed === null
              ? 'Checking the rule…'
              : `Checked ${elapsed === 0 ? 'just now' : `${elapsed} s ago`} · checking again shortly`;

  return (
    <div className="flex flex-col items-center gap-4 text-center">
      <LinkDiagram phase={phase} />
      <div aria-live="polite" className="space-y-1.5">
        {phase === 'linked' ? (
          <>
            <p className="usage-link-rise text-title-section text-text">
              Usage reports linked
            </p>
            <p className="usage-link-rise text-body-sm text-text-muted [animation-delay:120ms]">
              The usage card now shows Anthropic&apos;s figures for this service
              account.
            </p>
          </>
        ) : (
          <>
            <p className="text-title-section text-text">
              {phase === 'fetching'
                ? 'Scope found'
                : phase === 'delayed'
                  ? 'Scope granted · first report pending'
                  : 'Waiting for the new scope'}
            </p>
            {phase === 'delayed' ? (
              <p className="max-w-sm text-body-sm text-text-muted">
                Anthropic hasn&apos;t sent the first report yet. The card
                switches to Reported on its own; if it still says Estimated
                after 10 min, run Re-check in the WIF section to see why.
              </p>
            ) : phase === 'fetching' ? (
              <p className="text-body-sm text-text-muted">
                Linking the usage card.
              </p>
            ) : canRecheck ? (
              <p className="text-body-sm text-text-muted">
                Keep this open. cc-lb re-checks the rule and finishes on its own
                once Anthropic grants the scope.
              </p>
            ) : (
              <p className="text-body-sm text-text-muted">
                You can&apos;t run Re-check. Ask an operator with Re-check
                access to run it on this upstream after the rule changes.
              </p>
            )}
          </>
        )}
      </div>
      {phase !== 'linked' ? (
        <div className="flex flex-col items-center gap-1.5 text-caption text-text-faint">
          {statusLine ? (
            <p data-testid="usage-link-status">{statusLine}</p>
          ) : null}
          <p className="flex flex-wrap items-center justify-center gap-1">
            <span>Token scope</span>
            {scopes.length ? (
              scopes.map((scope) => (
                <Badge key={scope} tone="mono">
                  {scope}
                </Badge>
              ))
            ) : (
              <span>unknown</span>
            )}
          </p>
          {checkError ? (
            <p role="alert" className="max-w-sm text-warn-text">
              Last check failed: {checkError}. Retrying.
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
