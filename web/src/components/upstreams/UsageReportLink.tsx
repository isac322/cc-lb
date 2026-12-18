import { useQueryClient } from '@tanstack/react-query';
import { Check, Copy, ExternalLink } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { KeyUsageProvenance, Upstream } from '../../lib/api';
import { useRecheckApiKey } from '../../lib/queries';
import { Button, cx, Hint, Modal, Spinner } from '../ui/primitives';
import { copyText } from './connect/parts';

/**
 * Anthropic WIF upstreams serve requests with any rule scope, but Anthropic's
 * own usage figures need `org:admin` on the federation rule. Until then the
 * usage card shows cc-lb's estimate and offers one small dialog in the
 * "verify in place" shape of DNS-verification screens: a short checklist of
 * what to change, copyable values, and a live check that ticks items off
 * while the dialog stays open.
 */

export const USAGE_REPORT_SCOPE = 'org:admin';
const CONSOLE_WORKLOAD_IDENTITY_URL =
  'https://platform.claude.com/keys/workload-identity';
/** Re-check cadence while the dialog is open: brisk at first, then gentler. */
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

/** Requests go out (solid); usage reports don't come back yet (dashed). */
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
          <span className="block max-w-64 whitespace-normal leading-5">
            cc-lb&apos;s estimate. Add{' '}
            <code className="font-mono">{USAGE_REPORT_SCOPE}</code> to see
            Anthropic&apos;s figures.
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
        <span className="text-accent-text">· Link</span>
      </button>
    </Hint>
  );
}

// ─── Dialog ──────────────────────────────────────────────────────────────────

type ItemState = 'done' | 'todo' | 'checking' | 'idle';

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

function ItemMark({ state, index }: { state: ItemState; index: number }) {
  if (state === 'done') {
    return (
      <svg
        aria-hidden="true"
        viewBox="0 0 20 20"
        className="usage-link-pop size-5 shrink-0"
      >
        <circle cx="10" cy="10" r="10" className="fill-traffic-success" />
        <path
          d="M5.8 10.2l2.9 2.9 5.5-5.8"
          fill="none"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          pathLength={1}
          className="usage-link-tick stroke-bg-sub"
        />
      </svg>
    );
  }
  if (state === 'checking') {
    return (
      <span className="flex size-5 shrink-0 items-center justify-center text-text-faint">
        <Spinner />
      </span>
    );
  }
  return (
    <span
      aria-hidden="true"
      className={cx(
        'flex size-5 shrink-0 items-center justify-center rounded-full border text-caption tabular-nums',
        state === 'todo'
          ? 'border-accent text-accent-text'
          : 'border-subtle-strong text-text-faint',
      )}
    >
      {index}
    </span>
  );
}

const STATE_LABEL: Record<ItemState, string> = {
  done: 'done',
  todo: 'to do',
  checking: 'checking',
  idle: 'not started',
};

function Item({
  index,
  state,
  title,
  children,
}: {
  index: number;
  state: ItemState;
  title: string;
  children?: ReactNode;
}) {
  return (
    <li className="flex gap-3">
      <ItemMark state={state} index={index} />
      <div className="min-w-0 flex-1 space-y-1.5">
        <p
          className={cx(
            'text-body-sm',
            state === 'idle' ? 'text-text-muted' : 'text-text',
          )}
        >
          {title}
          <span className="sr-only">, {STATE_LABEL[state]}</span>
        </p>
        {children}
      </div>
    </li>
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

/**
 * Small dialog: what to change, with copyable values, and a live check.
 * While it is open it re-checks the upstream (the WIF section's Re-check)
 * until the token carries `org:admin`, then refreshes usage until
 * Anthropic's first report is observed. Closing it stops everything; a
 * hidden tab pauses the checks.
 */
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
  const recheck = useRecheckApiKey();
  const qc = useQueryClient();
  const exchange =
    upstream.wif_config?.exchange.kind === 'anthropic_rfc7523'
      ? upstream.wif_config.exchange
      : null;
  const principal = upstream.wif_principal;
  const hasScope = (principal?.scopes ?? []).includes(USAGE_REPORT_SCOPE);
  const role = principal?.service_account?.organization_role ?? null;
  const reported = provenance?.source === 'reported';
  const linked = hasScope && reported;

  const [lastCheckAt, setLastCheckAt] = useState<number | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [scopeSeenAt, setScopeSeenAt] = useState<number | null>(null);
  const [reportSlow, setReportSlow] = useState(false);
  const openedAt = useRef(Date.now());
  const elapsed = useElapsedSeconds(lastCheckAt);

  useEffect(() => {
    if (!open) return;
    openedAt.current = Date.now();
    setLastCheckAt(null);
    setCheckError(null);
    setReportSlow(false);
  }, [open]);
  useEffect(() => {
    if (open && hasScope && scopeSeenAt === null) setScopeSeenAt(Date.now());
  }, [open, hasScope, scopeSeenAt]);

  // Re-check while open, permitted, and the scope is still missing.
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
      const fast = Date.now() - openedAt.current < RECHECK_FAST_FOR_MS;
      timer = window.setTimeout(run, fast ? RECHECK_FAST_MS : RECHECK_SLOW_MS);
    };
    void run();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, canRecheck, hasScope, mutate, upstream.id]);

  // After the scope lands: refresh usage until a report is observed.
  useEffect(() => {
    if (!open || scopeSeenAt === null || reported) return;
    const refresh = window.setInterval(
      () => {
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
          Math.max(0, scopeSeenAt + REPORT_WAIT_MS - Date.now()),
        );
    return () => {
      window.clearInterval(refresh);
      window.clearTimeout(slowDown);
    };
  }, [open, scopeSeenAt, reported, reportSlow, qc, upstream.id]);

  const roleState: ItemState = role === 'admin' ? 'done' : 'todo';
  const scopeState: ItemState = hasScope
    ? 'done'
    : canRecheck && lastCheckAt === null
      ? 'checking'
      : 'todo';
  const reportState: ItemState = reported
    ? 'done'
    : hasScope
      ? 'checking'
      : 'idle';

  const status = linked
    ? null
    : !canRecheck && !hasScope
      ? 'Ask someone with Re-check access to verify.'
      : hasScope
        ? reportSlow
          ? 'Can take a few minutes. You can close this.'
          : 'Waiting for the first report…'
        : elapsed === null
          ? 'Checking…'
          : `Checking every few seconds · last ${elapsed === 0 ? 'just now' : `${elapsed}s ago`}`;

  return (
    <Modal
      open={open}
      onOpenChange={(next) => onOpenChange(next)}
      size="sm"
      title={linked ? 'Usage reports linked' : 'Show Anthropic’s usage'}
      footer={
        <>
          <p
            aria-live="polite"
            data-testid="usage-link-status"
            className="mr-auto text-caption text-text-faint"
          >
            {status}
          </p>
          <Button
            variant={linked ? 'primary' : 'secondary'}
            onClick={() => onOpenChange(false)}
          >
            {linked ? 'Done' : 'Close'}
          </Button>
        </>
      }
    >
      <ol className="space-y-4">
        <Item
          index={1}
          state={roleState}
          title={
            roleState === 'done'
              ? `${principal?.service_account?.name ?? 'Service account'} is Admin`
              : 'Make the service account Admin'
          }
        >
          {roleState === 'done' || !exchange ? null : (
            <CopyValue
              value={exchange.service_account_id}
              label="service account ID"
            />
          )}
        </Item>
        <Item
          index={2}
          state={scopeState}
          title={
            hasScope
              ? 'Rule grants org:admin'
              : 'Add org:admin to the federation rule'
          }
        >
          {hasScope || !exchange ? null : (
            <div className="flex flex-wrap items-center gap-1.5">
              <CopyValue
                value={exchange.federation_rule_id}
                label="federation rule ID"
              />
              <CopyValue value={USAGE_REPORT_SCOPE} label="scope" />
              <a
                href={CONSOLE_WORKLOAD_IDENTITY_URL}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 text-caption text-accent-text underline underline-offset-2 hover:text-text max-md:min-h-11"
              >
                Console
                <ExternalLink aria-hidden="true" className="size-3" />
              </a>
            </div>
          )}
        </Item>
        <Item
          index={3}
          state={reportState}
          title={reported ? 'Anthropic’s figures are in' : 'First report'}
        />
      </ol>
      {checkError && !hasScope ? (
        <p role="alert" className="mt-3 text-caption text-warn-text">
          {checkError}
        </p>
      ) : null}
    </Modal>
  );
}
