import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { type ReactNode, useEffect, useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  COPY,
  FIRE_NOW_COOLDOWN_MS,
  type FireErrorReason,
  LEASE_PANEL_AUTO_DISMISS_MS,
  TOAST_DURATIONS,
} from '../../../lib/copy/warmup';
import { reportFailure } from '../../../lib/errors';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { limitName } from '../../../lib/limitNames';
import {
  capabilitiesOf,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import {
  type FireNowResponse,
  type PluginEntry,
  type Upstream,
  useClearUpstreamWarmupDialectPlugin,
  useFireNowUpstreamWarmup,
  usePluginRegistry,
  useUpdateUpstreamWarmupSettings,
  useWarmupSummary,
  type WarmupAttempt,
  type WarmupLane,
  type WarmupLaneSummary,
} from '../../../lib/queries';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { undoToast } from '../../kit/undoToast';
import { LoadFailure } from '../../ui/LoadFailure';
import {
  Button,
  cx,
  Hint,
  Notice,
  SegmentedControl,
  Skeleton,
  StatusBadge,
  ToggleSwitch,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { Select } from '../../ui/Select';
import { WindowSwatch } from '../../ui/WindowSwatch';
import { ANCHOR_CLASS } from '../connect/parts';
import { SetupRow } from '../SetupRow';
import { useUndoUpstream } from '../undoUpstream';
import { OUTCOME_LABEL, REASON_LABEL } from './parts/copy';
import { laneFailureAttempt } from './parts/warmupViewModel';
import { WarmupHistoryDrawer } from './WarmupHistoryDrawer';

function pluginSupportsWarmup(
  p: PluginEntry,
  provider: ProviderFamily,
): boolean {
  if (!p.supported_slots?.includes('shape')) return false;
  return `shape_${provider}` in p.hook_metadata;
}

function isStaleRevisionError(err: unknown): boolean {
  const maybe = err as {
    status?: number;
    code?: string | null;
    body?: unknown;
  };
  if (maybe.status === 412) return true;
  if (maybe.status !== 409) return false;
  if (maybe.code === 'stale_revision') return true;
  const body = maybe.body;
  return (
    typeof body === 'object' &&
    body !== null &&
    'error' in body &&
    (body as { error?: unknown }).error === 'stale_revision'
  );
}

function currentRevisionFromError(err: unknown): number | null {
  const body = (err as { body?: unknown }).body;
  if (typeof body !== 'object' || body === null) return null;
  const current = Number(
    (body as { current_revision?: unknown }).current_revision,
  );
  return Number.isFinite(current) ? current : null;
}

// Failure reasons caused by the stored sign-in: only a reconnect fixes them.
const CREDENTIAL_FAILURE_REASONS: Record<string, true> = {
  credential_decrypt_failed: true,
  oauth_credentials_missing: true,
  oauth_refresh_failed: true,
  auth_failed: true,
};

const PROVIDER_NAME: Record<ProviderFamily, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Google',
  xai: 'xAI',
  muse: 'Meta',
};

type FireLaneChoice = 'both' | WarmupLane;

/** `undefined` is the implicit primary lane of a single-lane upstream. */
type FireTarget = WarmupLane | undefined;

function laneName(lane: FireTarget): string | null {
  return lane ? COPY.laneLabels[lane] : null;
}

/** Bold "Lane name:" prefix for panels on multi-lane upstreams. */
function LanePrefix({ lane }: { lane: FireTarget }) {
  const name = laneName(lane);
  if (!name) return null;
  return (
    <>
      <span className="font-medium">{name}:</span>{' '}
    </>
  );
}

/** What one attempt did, in words: outcome, reason and age. */
function AttemptValue({ attempt }: { attempt: WarmupAttempt }) {
  return (
    <StatusBadge
      // A failed warm-up does not stop requests, so it raises no alarm.
      tone={attempt.status === 'success' ? 'ok' : 'neutral'}
      label={OUTCOME_LABEL[attempt.status]}
    />
  );
}

function AttemptNote({
  attempt,
  onOpen,
  openLabel,
}: {
  attempt: WarmupAttempt;
  onOpen: () => void;
  openLabel: string;
}) {
  return (
    <span className="inline-flex flex-wrap items-baseline gap-x-3">
      <span>
        {/* A new limit window is what "Worked" already says. */}
        {attempt.reason && attempt.reason !== 'cycle_advanced'
          ? `${REASON_LABEL[attempt.reason]}, `
          : null}
        <RelativeTime ts={attempt.attempted_at_unix_secs * 1000} />
      </span>
      <SdkButton
        type="button"
        aria-label={openLabel}
        onClick={onOpen}
        className={cx(ANCHOR_CLASS, 'rounded-xs')}
      >
        See run
      </SdkButton>
    </span>
  );
}

const OFF = { tone: 'neutral', label: 'Off' } as const;
const PAUSED = { tone: 'neutral', label: 'Paused' } as const;
const FAILING = { tone: 'neutral', label: 'Failing' } as const;

/** Every model group's newest result as one word beside the title. */
function warmupState(lanes: readonly WarmupLaneSummary[]): {
  tone: 'ok' | 'neutral';
  label: string;
} {
  const reported = lanes.filter((lane) => lane.eligible);
  const failures = reported.map(laneFailureAttempt).filter((a) => a !== null);
  if (failures.some((a) => a.status === 'permanent_failure')) {
    return FAILING;
  }
  if (failures.length > 0) return { tone: 'neutral', label: 'Retrying' };
  if (reported.some((lane) => lane.last_attempt?.status === 'success')) {
    return { tone: 'ok', label: 'Healthy' };
  }
  return reported.some((lane) => lane.last_attempt != null)
    ? { tone: 'neutral', label: 'Idle' }
    : { tone: 'neutral', label: 'Not run yet' };
}

/** The last and the next run of one model group. */
function LaneFacts({
  lane,
  running,
  pending,
  fallbackAt,
  suffix,
  onOpen,
  openLabel,
}: {
  lane: WarmupLaneSummary | undefined;
  /** False while warm-up or its upstream is off: no run will come. */
  running: boolean;
  pending: boolean;
  /** Shown when no attempt is on record (any-lane success time). */
  fallbackAt: number | null;
  suffix: string;
  onOpen: () => void;
  openLabel: string;
}) {
  const last = lane?.last_attempt ?? null;
  const failure = lane ? laneFailureAttempt(lane) : null;
  const nextAt = lane?.next_scheduled_at_unix_secs;
  return (
    <RunFacts>
      <RunFact
        label="Last run"
        data-testid={`warmup-last${suffix}`}
        value={
          pending ? (
            <Skeleton as="span" className="inline-block h-4 w-28" />
          ) : last ? (
            <AttemptValue attempt={last} />
          ) : fallbackAt ? (
            <RelativeTime ts={fallbackAt * 1000} />
          ) : (
            'Never'
          )
        }
        note={
          last ? (
            <AttemptNote attempt={last} onOpen={onOpen} openLabel={openLabel} />
          ) : undefined
        }
      />
      {/* A skipped run does not settle an earlier failure. */}
      {failure && failure.id !== last?.id ? (
        <RunFact
          label="Last failure"
          data-testid={`warmup-last-failure${suffix}`}
          value={<AttemptValue attempt={failure} />}
          note={
            <>
              {failure.reason ? `${REASON_LABEL[failure.reason]}, ` : null}
              <RelativeTime ts={failure.attempted_at_unix_secs * 1000} />
            </>
          }
        />
      ) : null}
      {running ? (
        <RunFact
          label="Next run"
          data-testid={`warmup-next-value${suffix}`}
          value={
            pending ? (
              <Skeleton as="span" className="inline-block h-4 w-24" />
            ) : nextAt ? (
              <RelativeTime ts={nextAt * 1000} />
            ) : (
              'Not scheduled'
            )
          }
        />
      ) : null}
    </RunFacts>
  );
}

function RunFacts({ children }: { children: ReactNode }) {
  return (
    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-body @3xl:pt-1.5">
      {children}
    </dl>
  );
}

function RunFact({
  label,
  value,
  note,
  'data-testid': testId,
}: {
  label: string;
  value: ReactNode;
  note?: ReactNode;
  'data-testid'?: string;
}) {
  return (
    <>
      <dt className="text-text-faint">{label}</dt>
      <dd className="flex min-w-0 flex-wrap items-center gap-x-2">
        <span data-testid={testId} className="font-medium text-text">
          {value}
        </span>
        {note ? (
          <span className="text-body-sm text-text-faint">{note}</span>
        ) : null}
      </dd>
    </>
  );
}

/** The warm-up runs of an upstream and what they add up to, in one word. */
function useWarmupStatus(upstream: Upstream, credentialNoticeShown: boolean) {
  const summaryQ = useWarmupSummary(upstream.id);
  const { byId } = useUpstreamStates();
  const lanes: readonly WarmupLaneSummary[] = summaryQ.data?.lanes ?? [];
  const applyError = upstream.status.last_apply_error;
  const signInBroken =
    applyError === 'status_400' ||
    applyError === 'status_401' ||
    applyError === 'refresh_token_expired' ||
    Boolean(
      byId
        .get(upstream.id)
        ?.faults.some((fault) => fault.effect?.startsWith('Not serving')),
    );
  const failedOnSignIn = lanes.some((lane) => {
    const reason = laneFailureAttempt(lane)?.reason;
    return reason != null && CREDENTIAL_FAILURE_REASONS[reason];
  });
  const needsSignIn = signInBroken || (credentialNoticeShown && failedOnSignIn);
  return {
    summaryQ,
    lanes,
    needsSignIn,
    // An answer from before a failed read must not pass for current.
    status:
      summaryQ.data === undefined || summaryQ.isError
        ? null
        : !upstream.warmup_enabled
          ? OFF
          : !upstream.enabled
            ? PAUSED
            : needsSignIn
              ? FAILING
              : warmupState(lanes),
  };
}

type WarmupCardProps = {
  upstream: Upstream;
  /** True when the page already shows a reconnect notice for this upstream. */
  credentialNoticeShown?: boolean;
};

export function WarmupCardMinimal({
  upstream,
  credentialNoticeShown = false,
}: WarmupCardProps) {
  if (!capabilitiesOf(upstream.kind).warmup) {
    return null;
  }
  return (
    <WarmupCardMinimalInner
      key={upstream.id}
      upstream={upstream}
      credentialNoticeShown={credentialNoticeShown}
    />
  );
}

function WarmupCardMinimalInner({
  upstream,
  credentialNoticeShown,
}: Required<WarmupCardProps>) {
  const can = useOrdinaryPermission();
  const canEdit = can('upstreams:update');
  const canFire = can('upstreams:warmup');
  const updateSettings = useUpdateUpstreamWarmupSettings();
  const clearPlugin = useClearUpstreamWarmupDialectPlugin();
  const fireWarmup = useFireNowUpstreamWarmup();
  const registry = usePluginRegistry();
  const { summaryQ, lanes, needsSignIn, status } = useWarmupStatus(
    upstream,
    credentialNoticeShown,
  );
  const summary = summaryQ.data;
  const multiLane = lanes.length > 1;
  // Only multi-lane upstreams name lanes on the wire; a single-lane upstream
  // keeps the plain fire-now URL.
  const fireLaneChoices: readonly WarmupLane[] = multiLane
    ? lanes.filter((l) => l.eligible).map((l) => l.lane)
    : [];

  const [staleRevisionVisible, setStaleRevisionVisible] = useState(false);
  const [revisionOverride, setRevisionOverride] = useState<number | null>(null);
  const [pendingPluginValue, setPendingPluginValue] = useState<string | null>(
    null,
  );
  const [leasePanels, setLeasePanels] = useState<
    { lane: FireTarget; heldBy: string }[]
  >([]);
  const [errorPanels, setErrorPanels] = useState<
    { lane: FireTarget; reason: FireErrorReason }[]
  >([]);
  const [fireCooldown, setFireCooldown] = useState(false);
  const [firing, setFiring] = useState(false);
  const [fireLaneChoice, setFireLaneChoice] = useState<FireLaneChoice>('both');
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [historyAttempt, setHistoryAttempt] = useState<WarmupAttempt | null>(
    null,
  );
  const [historyLane, setHistoryLane] = useState<WarmupLane | 'all'>('all');

  const isMountedRef = useRef(true);
  const cooldownTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (cooldownTimerRef.current !== null) {
        clearTimeout(cooldownTimerRef.current);
        cooldownTimerRef.current = null;
      }
    };
  }, []);

  const [confirmFireOpen, setConfirmFireOpen] = useState(false);
  // Asked only when the plugin in use has settings that would be lost.
  const [confirmPluginOpen, setConfirmPluginOpen] = useState(false);
  const [confirmPluginValue, setConfirmPluginValue] = useState('');
  const undoUpstream = useUndoUpstream();
  const runReasonId = useId();
  const unavailableFireLane =
    fireLaneChoice !== 'both' && !fireLaneChoices.includes(fireLaneChoice)
      ? fireLaneChoice
      : null;
  const noEligibleFireLanes = multiLane && fireLaneChoices.length === 0;
  const onlyFireLane =
    fireLaneChoices.length === 1 ? fireLaneChoices[0] : undefined;

  useEffect(() => {
    if (confirmFireOpen && onlyFireLane) {
      setFireLaneChoice((choice) =>
        choice === 'both' ? onlyFireLane : choice,
      );
    }
  }, [confirmFireOpen, onlyFireLane]);

  const storedPluginId = upstream.warmup_dialect_plugin?.wasm_registry_id ?? '';
  const selectedPluginValue = pendingPluginValue ?? storedPluginId;
  // The saved choice stays on show until the inventory carries it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the stored plugin is the trigger, not a read
  useEffect(() => setPendingPluginValue(null), [storedPluginId]);

  useEffect(() => {
    if (leasePanels.length === 0) return;
    const timer = setTimeout(
      () => setLeasePanels([]),
      LEASE_PANEL_AUTO_DISMISS_MS,
    );
    return () => clearTimeout(timer);
  }, [leasePanels]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: revision is the trigger, not a read
  useEffect(() => {
    setStaleRevisionVisible(false);
    setRevisionOverride(null);
  }, [upstream.spec_revision]);

  const handleToggle = async () => {
    if (settingsPending) return;
    const wasOn = upstream.warmup_enabled;
    try {
      const updated = await updateSettings.mutateAsync({
        id: upstream.id,
        spec_revision: revisionOverride ?? upstream.spec_revision,
        body: { warmup_enabled: !wasOn },
      });
      setStaleRevisionVisible(false);
      setRevisionOverride(null);
      undoToast({
        key: `upstream:${upstream.id}:warmup`,
        message: `Warm-up for ${upstream.name} is ${wasOn ? 'off' : 'on'}`,
        onUndo: () => {
          undoUpstream(
            updated,
            (now) => now.warmup_enabled === !wasOn,
            (spec_revision) =>
              updateSettings.mutateAsync({
                id: upstream.id,
                spec_revision,
                body: { warmup_enabled: wasOn },
              }),
          ).catch((err: unknown) =>
            reportFailure(`Warm-up for ${upstream.name} not changed back`, err),
          );
        },
      });
    } catch (err) {
      if (isStaleRevisionError(err) && isMountedRef.current) {
        setStaleRevisionVisible(true);
        setRevisionOverride(currentRevisionFromError(err));
      } else {
        reportFailure(
          `Warm-up for ${upstream.name} was not turned ${wasOn ? 'off' : 'on'}`,
          err,
        );
      }
    }
  };

  /** Saves a plugin, or none for `''`. */
  const putPlugin = (pluginId: string, specRevision: number) =>
    pluginId
      ? updateSettings.mutateAsync({
          id: upstream.id,
          spec_revision: specRevision,
          body: {
            warmup_dialect_plugin: { wasm_registry_id: pluginId, config: {} },
          },
        })
      : clearPlugin.mutateAsync({
          id: upstream.id,
          spec_revision: specRevision,
        });

  const applyPlugin = async (next: string) => {
    const previous = storedPluginId;
    const settingsLost = Boolean(plugin?.config_set);
    setPendingPluginValue(next);
    try {
      const updated = await putPlugin(
        next,
        revisionOverride ?? upstream.spec_revision,
      );
      const message = `Warm-up for ${upstream.name} uses ${
        next ? pluginNameOf(next) : 'the default request'
      }`;
      if (settingsLost) toast.success(message);
      else {
        undoToast({
          key: `upstream:${upstream.id}:warmup-plugin`,
          message,
          onUndo: () => {
            undoUpstream(
              updated,
              (now) =>
                (now.warmup_dialect_plugin?.wasm_registry_id ?? '') === next,
              (specRevision) => putPlugin(previous, specRevision),
            ).catch((err: unknown) =>
              reportFailure(
                `Warm-up for ${upstream.name} not changed back`,
                err,
              ),
            );
          },
        });
      }
      setStaleRevisionVisible(false);
      setRevisionOverride(null);
    } catch (err) {
      if (isStaleRevisionError(err) && isMountedRef.current) {
        setStaleRevisionVisible(true);
        setRevisionOverride(currentRevisionFromError(err));
        return;
      }
      setPendingPluginValue(null);
      reportFailure(`Request plugin for ${upstream.name} was not changed`, err);
    } finally {
      setConfirmPluginOpen(false);
    }
  };

  const handlePluginChange = (next: string) => {
    if (settingsPending || next === storedPluginId) return;
    if (plugin?.config_set) {
      setConfirmPluginValue(next);
      setConfirmPluginOpen(true);
    } else {
      void applyPlugin(next);
    }
  };

  const handleFireNow = async () => {
    if (!summary || firing || unavailableFireLane || noEligibleFireLanes)
      return;
    const upstreamName = upstream.name;
    setFiring(true);
    setLeasePanels([]);
    setErrorPanels([]);
    const targets: FireTarget[] = !multiLane
      ? [undefined]
      : fireLaneChoice === 'both'
        ? [...fireLaneChoices]
        : [fireLaneChoice];
    try {
      // One request per lane; each lane reports its own outcome.
      const results = await Promise.allSettled(
        targets.map((lane) =>
          fireWarmup.mutateAsync({ id: upstream.id, lane }),
        ),
      );
      const mounted = isMountedRef.current;
      if (mounted) {
        setConfirmFireOpen(false);
      }
      const leases: { lane: FireTarget; heldBy: string }[] = [];
      const errors: { lane: FireTarget; reason: FireErrorReason }[] = [];
      let firedAny = false;
      results.forEach((result, index) => {
        const lane = targets[index];
        const name = laneName(lane);
        if (result.status === 'rejected') {
          reportFailure(
            `Warm-up for ${upstreamName} did not run${name ? ` for ${name}` : ''}`,
            result.reason,
          );
          return;
        }
        const res: FireNowResponse = result.value;
        if (res.fired) {
          firedAny = true;
          const sent = `Warm-up for ${upstreamName} sent`;
          toast.success(name ? `${sent} to ${name}` : sent, {
            duration: TOAST_DURATIONS.success,
          });
        } else if (res.reason === 'lease_held') {
          leases.push({ lane, heldBy: res.held_by });
        } else {
          errors.push({ lane, reason: res.reason });
        }
      });
      if (!mounted) {
        // Card unmounted (another upstream or tab opened meanwhile):
        // skip component state/timers while preserving user-visible feedback.
        for (const lease of leases) {
          const name = laneName(lease.lane);
          const detail = COPY.leaseHeldTemplate.replace(
            '{heldBy}',
            lease.heldBy,
          );
          toast.info(
            `${upstreamName}: ${name ? `${name}: ${detail}` : detail}`,
          );
        }
        for (const err of errors) {
          const name = laneName(err.lane);
          const detail = COPY.fireErrorReasons[err.reason];
          toast.error(
            `${upstreamName}: ${name ? `${name}: ${detail}` : detail}`,
          );
        }
        return;
      }
      setLeasePanels(leases);
      setErrorPanels(errors);
      if (firedAny) {
        setFireCooldown(true);
        if (cooldownTimerRef.current !== null) {
          clearTimeout(cooldownTimerRef.current);
        }
        cooldownTimerRef.current = setTimeout(() => {
          cooldownTimerRef.current = null;
          if (isMountedRef.current) {
            setFireCooldown(false);
          }
        }, FIRE_NOW_COOLDOWN_MS);
      }
    } finally {
      if (isMountedRef.current) {
        setFiring(false);
      }
    }
  };

  const openFireConfirm = () => {
    if (fireCooldown || runBlocked) return;
    setFireLaneChoice('both');
    setConfirmFireOpen(true);
  };

  const openHistory = (
    lane: WarmupLane | 'all' = 'all',
    attempt: WarmupAttempt | null = null,
  ) => {
    setHistoryAttempt(attempt);
    setHistoryLane(multiLane ? lane : 'all');
    setDrawerOpen(true);
  };

  const shapePlugins =
    registry.data?.entries.filter((p: PluginEntry) =>
      pluginSupportsWarmup(p, providerOf(upstream.kind)),
    ) ?? [];
  const selectedPluginKnown =
    !selectedPluginValue ||
    shapePlugins.some((p) => p.id === selectedPluginValue);
  const settingsPending = updateSettings.isPending || clearPlugin.isPending;
  const summaryPending = summaryQ.isPending;
  const pluginRegistryPending = registry.isPending;

  const plugin = summary?.dialect_plugin ?? upstream.warmup_dialect_plugin;

  const provider = providerOf(upstream.kind);

  // `lanes` may be empty (a degraded response).
  const primaryLane: WarmupLaneSummary | undefined = lanes[0];
  const runBlocked: string | null = !canFire
    ? 'Your role cannot run a warm-up.'
    : needsSignIn
      ? 'Needs a working sign-in'
      : !upstream.enabled
        ? 'Turn this upstream on first.'
        : !upstream.warmup_enabled
          ? 'Turn warm-up on to run it.'
          : noEligibleFireLanes
            ? 'This account reports no limits to warm up.'
            : null;
  const pluginEditable =
    canEdit && (shapePlugins.length > 0 || Boolean(storedPluginId));
  const nonePluginFits =
    !storedPluginId && registry.data !== undefined && shapePlugins.length === 0;
  const pluginNameOf = (id: string) =>
    shapePlugins.find((p) => p.id === id)?.name ??
    COPY.unknownPluginTemplate.replace('{id}', id);
  const vendor = PROVIDER_NAME[provider];

  return (
    <>
      <SetupRow
        data-testid="warmup-card"
        title="Warm-up"
        titleAddon={
          status ? (
            <span data-testid="warmup-status-value">
              <StatusBadge {...status} />
            </span>
          ) : undefined
        }
        action={
          <>
            <Button
              variant="ghost"
              data-testid="warmup-history-button"
              onClick={() => openHistory()}
            >
              History
            </Button>
            <Hint label={runBlocked} openOnActivate={runBlocked != null}>
              <Button
                data-testid="warmup-fire-now"
                onClick={openFireConfirm}
                // Model groups come from the summary; running before it loads
                // would silently drop one of them.
                disabled={
                  runBlocked == null &&
                  (!summary || firing || fireWarmup.isPending)
                }
                // Not `disabled` with a reason: the keyboard must reach it.
                aria-disabled={runBlocked != null || fireCooldown || undefined}
                aria-describedby={runBlocked ? runReasonId : undefined}
                className={runBlocked ? 'control-disabled' : undefined}
              >
                {COPY.fireNowButtonLabel}
              </Button>
            </Hint>
            <ToggleSwitch
              variant="compact"
              role="switch"
              aria-label="Warm-up"
              checked={upstream.warmup_enabled}
              data-testid="warmup-switch"
              disabled={!canEdit}
              loading={settingsPending}
              title={canEdit ? undefined : 'Your role cannot change warm-up'}
              onChange={() => void handleToggle()}
              className="ml-1"
            />
          </>
        }
      >
        {/* Only where it is about to be turned on for the first time. */}
        {summary &&
        !upstream.warmup_enabled &&
        lanes.every((lane) => lane.last_attempt == null) ? (
          <p className="text-body-sm text-text-faint @3xl:pt-1.5">
            {COPY.cardSubtitle}
          </p>
        ) : null}
        {runBlocked ? (
          <p
            id={runReasonId}
            data-testid="warmup-run-reason"
            className={
              // Connection already explains a broken sign-in.
              needsSignIn ? 'sr-only' : 'text-body-sm text-text-faint'
            }
          >
            {runBlocked}
          </p>
        ) : null}
        {staleRevisionVisible ? (
          <Notice role="status">
            <span data-testid="warmup-stale-hint">
              {COPY.staleRevisionHint}
            </span>
          </Notice>
        ) : null}
        {summaryQ.isError ? (
          <LoadFailure
            what="the warm-up status"
            error={summaryQ.error}
            retrying={summaryQ.isFetching}
            onRetry={() => void summaryQ.refetch()}
          />
        ) : null}
        {leasePanels.map(({ lane, heldBy }) => (
          <Notice key={`lease-${lane ?? 'primary'}`} role="status">
            <span data-testid="warmup-lease-panel" data-lane={lane}>
              <LanePrefix lane={lane} />
              {COPY.leaseHeldTemplate.replace('{heldBy}', heldBy)}
            </span>
          </Notice>
        ))}
        {errorPanels.map(({ lane, reason }) => (
          <Notice key={`error-${lane ?? 'primary'}`} role="alert">
            <span
              data-testid="warmup-error-panel"
              data-reason={reason}
              data-lane={lane}
            >
              <LanePrefix lane={lane} />
              {COPY.fireErrorReasons[reason]}
            </span>
          </Notice>
        ))}

        {summaryQ.isError && !summary ? null : multiLane ? (
          <div data-testid="warmup-lanes" className="flex flex-col gap-3">
            {lanes.map((lane) => (
              <section
                key={lane.lane}
                aria-label={COPY.laneLabels[lane.lane]}
                data-testid={`warmup-lane-${lane.lane}`}
                data-eligible={lane.eligible}
              >
                <div className="flex flex-wrap items-baseline gap-x-3 @3xl:pt-1.5">
                  <h4 className="text-body font-medium text-text">
                    {COPY.laneLabels[lane.lane]}
                  </h4>
                  <span className="flex flex-wrap gap-x-3 text-body-sm text-text-faint">
                    {lane.eligible
                      ? lane.target_windows.map((window) => (
                          <span
                            key={window}
                            className="inline-flex items-center gap-1.5"
                          >
                            <WindowSwatch window={window} />
                            {/* The heading already names the model group. */}
                            {limitName(provider, window).full.split(',')[0]}
                          </span>
                        ))
                      : COPY.laneNotReported}
                  </span>
                </div>
                {lane.eligible ? (
                  <LaneFacts
                    lane={lane}
                    running={upstream.enabled && upstream.warmup_enabled}
                    pending={false}
                    fallbackAt={null}
                    suffix={`-${lane.lane}`}
                    onOpen={() => openHistory(lane.lane, lane.last_attempt)}
                    openLabel={`See the last run for ${COPY.laneLabels[lane.lane]}`}
                  />
                ) : null}
              </section>
            ))}
          </div>
        ) : (
          <div>
            <LaneFacts
              lane={primaryLane}
              running={upstream.enabled && upstream.warmup_enabled}
              pending={summaryPending}
              fallbackAt={upstream.status.last_warmup_at_unix_secs ?? null}
              suffix=""
              onOpen={() =>
                openHistory('all', primaryLane?.last_attempt ?? null)
              }
              openLabel="See the last warm-up run"
            />
          </div>
        )}

        {storedPluginId || pluginEditable || nonePluginFits ? (
          <div
            data-testid="warmup-plugin-row"
            className="flex flex-wrap items-center gap-x-4 gap-y-1 text-body"
          >
            <span className="text-text-faint">Request plugin</span>
            {nonePluginFits ? (
              <>
                <span className="font-medium text-text">None</span>
                <Link
                  to="/plugins"
                  search={{ plugin: undefined, action: undefined }}
                  className={cx(ANCHOR_CLASS, 'rounded-xs')}
                >
                  Plugins
                </Link>
              </>
            ) : pluginRegistryPending ? (
              <Skeleton as="span" className="inline-block h-4 w-40" />
            ) : pluginEditable ? (
              <div className="min-w-0 max-w-form flex-[1_1_9rem]">
                <Select
                  id="dialect-plugin-select"
                  data-testid="warmup-plugin-select"
                  className="w-full"
                  value={selectedPluginValue}
                  onChange={handlePluginChange}
                  aria-label={COPY.dialectPluginLabel}
                  allLabel={COPY.defaultPluginOption}
                  options={[
                    ...(selectedPluginValue && !selectedPluginKnown
                      ? [
                          {
                            value: selectedPluginValue,
                            label: COPY.unknownPluginTemplate.replace(
                              '{id}',
                              selectedPluginValue,
                            ),
                          },
                        ]
                      : []),
                    ...shapePlugins.map((p: PluginEntry) => ({
                      value: p.id,
                      label: p.name,
                    })),
                  ]}
                />
              </div>
            ) : (
              <span className="font-medium text-text">
                {pluginNameOf(selectedPluginValue)}
              </span>
            )}
            {plugin?.config_set ? (
              <span className="text-body-sm text-text-faint">
                with its own settings
              </span>
            ) : null}
          </div>
        ) : null}

        <ImpactDialog
          open={canFire && confirmFireOpen}
          title={`Run a warm-up on ${upstream.name}?`}
          tone="neutral"
          stops={[
            `cc-lb sends one small real request to ${vendor}${fireLaneChoices.length > 1 ? ' for each model group' : ''}. It counts toward this account's limits.`,
            'If a limit window is not open yet, it opens now and its reset time starts counting.',
          ]}
          confirmLabel={COPY.confirmFireConfirmLabel}
          confirmDisabledReason={
            unavailableFireLane
              ? COPY.fireLaneUnavailableTemplate.replace(
                  '{lane}',
                  COPY.laneLabels[unavailableFireLane],
                )
              : !summary
                ? 'Waiting for the warm-up status'
                : (runBlocked ?? undefined)
          }
          pending={firing || fireWarmup.isPending}
          onCancel={() => setConfirmFireOpen(false)}
          onConfirm={() => void handleFireNow()}
        >
          {fireLaneChoices.length > 1 ? (
            <div
              className="flex flex-wrap items-center gap-x-3 gap-y-2"
              data-testid="warmup-fire-lane-choice"
            >
              <span className="text-body text-text-muted">
                {COPY.laneFilterLabel}
              </span>
              <SegmentedControl
                ariaLabel={COPY.laneFilterLabel}
                value={fireLaneChoice}
                onChange={setFireLaneChoice}
                options={[
                  { value: 'both', label: COPY.laneFireBothOption },
                  ...fireLaneChoices.map((lane) => ({
                    value: lane,
                    label: COPY.laneShortLabels[lane],
                  })),
                ]}
              />
            </div>
          ) : null}
        </ImpactDialog>
        <ImpactDialog
          open={confirmPluginOpen}
          title={
            confirmPluginValue
              ? `Use ${pluginNameOf(confirmPluginValue)} instead of ${pluginNameOf(storedPluginId)}?`
              : `Remove ${pluginNameOf(storedPluginId)} from warm-up?`
          }
          stops={
            confirmPluginValue
              ? []
              : ['Warm-up goes back to the default request.']
          }
          lost={['The plugin’s saved settings.']}
          confirmLabel={
            confirmPluginValue
              ? 'Replace plugin'
              : COPY.confirmClearPluginConfirmLabel
          }
          pending={settingsPending}
          onCancel={() => setConfirmPluginOpen(false)}
          onConfirm={() => void applyPlugin(confirmPluginValue)}
        />
      </SetupRow>
      <WarmupHistoryDrawer
        key={historyAttempt?.id ?? 'all'}
        initialAttempt={historyAttempt}
        open={drawerOpen}
        onOpenChange={setDrawerOpen}
        upstream={upstream}
        lanes={lanes.map((l) => l.lane)}
        laneFilter={historyLane}
        onLaneFilterChange={setHistoryLane}
      />
    </>
  );
}
