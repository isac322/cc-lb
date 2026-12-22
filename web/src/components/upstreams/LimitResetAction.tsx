// Limit resets ("coupons" on the wire) of one subscription: the button beside
// its limits, the confirmation with every limit before and after, and the
// history of past resets; it owns its query, claim mutation and unknown-outcome marker so the
// surrounding page stays untouched.

import { ChevronRight, ExternalLink } from 'lucide-react';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { type CouponAdvice, deriveCouponAdvice } from '../../lib/couponAdvice';
import { couponInventoryForUpstream } from '../../lib/couponInventory';
import { formatWait, type NudgeQuotaWindow } from '../../lib/couponNudge';
import {
  type CouponEffects as CouponEffectsView,
  type CouponPresentation,
  chooseCouponGrant,
  chooseCouponGroupGrant,
  couponClaimMessage,
  couponGroupKey,
  couponInventory,
  couponScopeLabel,
  couponUsageLabel,
  groupCouponGrants,
  presentCoupon,
  presentCouponEffects,
} from '../../lib/couponPresentation';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import {
  claimErrorReason,
  clearPendingLimitResetOp,
  isUnknownClaimError,
  type LimitResetGrant,
  loadPendingLimitResetOp,
  newUuid,
  type PendingLimitResetOp,
  savePendingLimitResetOp,
  useClaimLimitReset,
} from '../../lib/limitResets';
import { capabilitiesOf, providerOf } from '../../lib/providers';
import type { Upstream } from '../../lib/queries';
import { ImpactDialog } from '../kit/ImpactDialog';
import { Button, cx, Drawer, Notice, Skeleton } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { Select } from '../ui/Select';
import {
  CouponEffects,
  couponRowName,
  withPageReadings,
} from './CouponEffects';
import { useCouponNudge } from './CouponNudge';
import { ANCHOR_CLASS } from './connect/parts';
import { ResetHistoryPanel } from './ResetHistoryPanel';

const ADVICE_TITLES: Record<CouponAdvice['kind'], string> = {
  nothing_to_restore: 'Nothing to reset',
  wait: 'You can wait',
  save: 'You may not need it',
  expiry: 'It expires soon',
  unknown: 'Not enough information',
  scope: 'It does not empty a full limit',
};

interface GrantBlock {
  /** Plain-text explanation, reused as the disabled-button popover. */
  label: string;
  /** True when the fix lives on claude.ai rather than in this app. */
  surface: boolean;
  /** True for the cooldown block, which the dialog shows as a countdown. */
  cooldown?: boolean;
}

function grantBlock(grant: LimitResetGrant, nowMs: number): GrantBlock | null {
  // usable_now can be stale relative to ends_at — a date-expired (or
  // unparseable) grant is never claimable regardless of the snapshot.
  if (grant.ends_at != null) {
    const endsMs = Date.parse(grant.ends_at);
    if (Number.isNaN(endsMs) || endsMs <= nowMs)
      return {
        label: 'This limit reset has expired',
        surface: false,
      };
  }
  if (grant.paused)
    return { label: 'The provider paused this limit reset', surface: false };
  for (const reason of grant.blocking) {
    switch (reason) {
      case 'expired':
        return {
          label: 'This limit reset has expired',
          surface: false,
        };
      case 'cooldown':
        return {
          label: 'Another reset was used recently',
          surface: false,
          cooldown: true,
        };
      case 'surface_restricted':
        return {
          label: 'This limit reset can only be used on claude.ai',
          surface: true,
        };
      case 'requires_limit':
        return {
          label: 'This limit reset works only once a limit is full',
          surface: false,
        };
      case 'unsupported_plan':
        return {
          label: 'The current plan does not include this limit reset',
          surface: false,
        };
      case 'plan_support_unreported':
        return {
          label: 'The provider does not say whether this plan can use it',
          surface: false,
        };
      case 'unsupported_reset_type':
        return {
          label: 'cc-lb cannot use this kind of reset',
          surface: false,
        };
      default:
        return {
          label:
            grant.unavailable_reason ??
            'This limit reset cannot be used right now',
          surface: false,
        };
    }
  }
  return grant.usable_now
    ? null
    : {
        label:
          grant.unavailable_reason ??
          'This limit reset cannot be used right now',
        surface: false,
      };
}

function blockingReason(
  grant: LimitResetGrant,
  cooldownUntil: string | null,
  nowMs: number,
): { text: ReactNode; surface: boolean } | null {
  const block = grantBlock(grant, nowMs);
  if (block == null) return null;
  // The dialog shows the live countdown for a cooldown; the shared label
  // stays plain text so the disabled-button popover can reuse it.
  if (block.cooldown && cooldownUntil) {
    return {
      text: (
        <>
          Another reset was used recently. This one works again{' '}
          <RelativeTime ts={new Date(cooldownUntil)} />.
        </>
      ),
      surface: block.surface,
    };
  }
  return { text: block.label, surface: block.surface };
}

export function LimitResetAction({
  upstream,
  credentialsStored,
  quotaWindows = [],
  renderTrigger,
  defaultOpen = false,
  onOpenChange,
  initialOwnedCount,
  returnFocus,
}: {
  upstream: Upstream;
  /** Whether OAuth credentials are stored (`has_credentials`); undefined
   *  while the OAuth status loads. Resets are claimed with the stored
   *  credential, so without one there is nothing to check or claim. */
  credentialsStored: boolean | undefined;
  /** Quota snapshots the page already renders — the nudge reads the same
   *  numbers, never a second source. */
  quotaWindows?: readonly NudgeQuotaWindow[];
  /** Compact entry points reuse this same action and confirmation flow. */
  renderTrigger?: (props: {
    onClick: () => void;
    disabled: boolean;
    loading: boolean;
  }) => ReactNode;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  initialOwnedCount?: number | null;
  returnFocus?: HTMLElement | null;
}) {
  const can = useOrdinaryPermission();
  const canReadAccount = can('upstreams:read_account');
  const canClaim = can('upstreams:claim_limit_reset');
  const isOpenAI = upstream.kind === 'openai_oauth';
  const isOauth = capabilitiesOf(upstream.kind).limitReset && canReadAccount;
  const providerFamily = providerOf(upstream.kind);
  const vendor = isOpenAI ? 'OpenAI' : 'Anthropic';
  const surfaceUrl = isOpenAI
    ? 'https://chatgpt.com/codex/settings/usage'
    : 'https://claude.ai/settings/usage';
  const providerSurface = isOpenAI ? 'ChatGPT usage' : 'claude.ai';
  const notConnected = isOauth && credentialsStored === false;
  const { resetsQ, nowMs, suppressed, nudge, derived, claimInFlight } =
    useCouponNudge(
      isOauth && credentialsStored === true ? upstream.id : null,
      quotaWindows,
    );
  const claim = useClaimLimitReset();
  // Use the same complete-list aging and capped-list fallback as Overview.
  const ownedInventoryCount = isOpenAI
    ? couponInventoryForUpstream({
        upstream,
        fleet: resetsQ.data
          ? { upstreams: [{ ...resetsQ.data, upstream_id: upstream.id }] }
          : undefined,
        nowMs,
      }).total
    : derived?.activeCount;

  const [dialogOpen, updateDialogOpen] = useState(defaultOpen);
  const workflowOpenRef = useRef(defaultOpen);
  const returnFocusRef = useRef<HTMLElement | null>(returnFocus ?? null);
  const setDialogOpen = useCallback((open: boolean) => {
    workflowOpenRef.current = open;
    updateDialogOpen(open);
  }, []);
  const restoreFocus = useCallback(() => {
    // A surface swap unmounts one overlay while the workflow stays open.
    // Only a real close returns focus to the original coupon entry point.
    if (workflowOpenRef.current) return false;
    return returnFocusRef.current?.isConnected ? returnFocusRef.current : true;
  }, []);
  useEffect(() => {
    onOpenChange?.(dialogOpen);
  }, [dialogOpen, onOpenChange]);
  const [pendingOp, setPendingOp] = useState<PendingLimitResetOp | null>(() =>
    loadPendingLimitResetOp(upstream.id),
  );
  const [surface, setSurface] = useState<'coupon' | 'history'>(() => {
    if (pendingOp != null) return 'coupon';
    if (credentialsStored === false) return 'history';
    if (initialOwnedCount !== undefined)
      return initialOwnedCount != null && initialOwnedCount > 0
        ? 'coupon'
        : 'history';
    return credentialsStored === true &&
      !resetsQ.isError &&
      ownedInventoryCount != null &&
      ownedInventoryCount > 0
      ? 'coupon'
      : 'history';
  });
  const [selectedGroupKey, setSelectedGroupKey] = useState<string | null>(null);
  const [selectedGrantId, setSelectedGrantId] = useState<string | null>(null);
  const [claimFeedback, setClaimFeedback] = useState<{
    title: string;
    message: string;
  } | null>(null);
  // Frozen confirmation view captured when a fresh claim is dispatched: the
  // modal keeps showing exactly what the user confirmed while the request is
  // in flight instead of swapping to the pending-op surface mid-request.
  const [inFlightView, setInFlightView] = useState<{
    grant: LimitResetGrant;
    presentation: CouponPresentation;
    effects: CouponEffectsView;
    advice: CouponAdvice | null;
    grants: LimitResetGrant[];
    activeCount: number;
  } | null>(null);
  // Two-step dismissal for an unresolved marker: the first click arms it and
  // shows the warning, the second clears the record.
  const [dismissArmed, setDismissArmed] = useState(false);
  // Synchronous latch: the shared claimInFlight flag only reflects on the
  // next render, so a ref guards against two dispatches in the same tick.
  const dispatchLatch = useRef(false);

  const data = resetsQ.data;
  const ember = couponInventory(data);

  // A persisted marker belongs to the account that started it. Counts can
  // never prove this operation's outcome, so the marker clears itself only
  // when the account or organization changes — a stale marker from a
  // previous account must never follow the new one. Everything else waits
  // for the user to refresh the status or dismiss the record.
  useEffect(() => {
    if (!pendingOp || !data?.account_id) return;
    if (
      pendingOp.account_id !== data.account_id ||
      pendingOp.organization_id !== data.organization_id
    ) {
      clearPendingLimitResetOp(upstream.id);
      setPendingOp(null);
    }
  }, [pendingOp, data, upstream.id]);

  useEffect(() => {
    if (!pendingOp) setDismissArmed(false);
  }, [pendingOp]);

  // Keep the action available for inspecting inventory, provider gates and
  // unknown outcomes. Missing or failed observations are never shown as zero.
  const queryError = resetsQ.isError;
  const loading = !notConnected && resetsQ.isPending && !data;
  const eligible = ember?.eligible === true;

  // Expired/depleted/not-yet-started grants never appear as a usable count or
  // a selectable option — activeGrants is the single filtered list.
  const selectableGrants = derived?.activeGrants ?? [];
  const hasOwnedCoupons =
    credentialsStored === true &&
    !queryError &&
    ownedInventoryCount != null &&
    ownedInventoryCount > 0;
  // Account-level cooldown blocks every grant, matching the nudge's usable
  // definition (an unparseable cooldown fails closed).
  const cooldownMs =
    ember?.cooldown_until != null ? Date.parse(ember.cooldown_until) : null;
  const cooldownActive =
    cooldownMs != null && (Number.isNaN(cooldownMs) || cooldownMs > nowMs);
  const grantReady = (
    g: LimitResetGrant | undefined | null,
  ): g is LimitResetGrant =>
    g?.usable_now === true &&
    !g.paused &&
    g.blocking.length === 0 &&
    !cooldownActive &&
    selectableGrants.includes(g);
  const readyGrants = selectableGrants.filter(grantReady);
  const observationOptions = { providerFresh: !queryError };
  const provider = isOpenAI ? 'openai' : 'anthropic';
  const groups = groupCouponGrants(selectableGrants, provider);
  const initialGrant = chooseCouponGrant(
    selectableGrants,
    readyGrants,
    quotaWindows,
    null,
    observationOptions,
  );
  const selectedGroup = groups.find(
    (group) =>
      group.key ===
      (selectedGroupKey ??
        (initialGrant ? couponGroupKey(initialGrant, provider) : null)),
  );
  const selected =
    selectedGrantId != null
      ? (selectedGroup?.grants.find((grant) => grant.id === selectedGrantId) ??
        null)
      : selectedGroup
        ? chooseCouponGroupGrant(selectedGroup, readyGrants)
        : null;
  const selectionKey = selectedGroup?.key;
  const selectionId = selected?.id;
  // Pin the exact credit being reviewed. Polling must never silently replace
  // a disappeared credit, even with another credit of the same type.
  useEffect(() => {
    if (
      !dialogOpen ||
      selectedGroupKey != null ||
      !selectionKey ||
      !selectionId
    )
      return;
    setSelectedGroupKey(selectionKey);
    setSelectedGrantId(selectionId);
  }, [dialogOpen, selectedGroupKey, selectionKey, selectionId]);
  const selectedPresentation = selected
    ? presentCoupon(selected, quotaWindows, observationOptions)
    : null;
  const { byId } = useUpstreamStates();
  const selectedEffects = selected
    ? withPageReadings(
        presentCouponEffects(selected, quotaWindows, {
          ...observationOptions,
          provider,
          weeklyResetsAt: ember?.weekly_resets_at,
        }),
        byId.get(upstream.id)?.limits,
      )
    : null;
  const selectedBlocking = selected
    ? blockingReason(selected, ember?.cooldown_until ?? null, nowMs)
    : null;
  const selectedUsable =
    credentialsStored === true &&
    eligible &&
    Boolean(data?.account_id && (isOpenAI || data.organization_id)) &&
    selected != null &&
    grantReady(selected) &&
    !selectedBlocking;
  const selectedAdvice =
    selected && selectedEffects
      ? deriveCouponAdvice({
          grant: selected,
          effects: selectedEffects,
          quotaWindows,
          nowMs,
          blocked: !selectedUsable || queryError || pendingOp != null,
        })
      : null;

  // Recorded activity is local admin data, independent of provider credentials
  // and inventory loading. Only an actual claim locks the entry point.
  const actionDisabled = claimInFlight;

  const openDialog = (event?: { currentTarget: EventTarget | null }) => {
    if (actionDisabled) return;
    returnFocusRef.current =
      returnFocus ??
      (event?.currentTarget instanceof HTMLElement
        ? event.currentTarget
        : document.activeElement instanceof HTMLElement
          ? document.activeElement
          : null);
    setSelectedGrantId(null);
    setSelectedGroupKey(null);
    setSurface(pendingOp != null || hasOwnedCoupons ? 'coupon' : 'history');
    setClaimFeedback(null);
    setDismissArmed(false);
    setDialogOpen(true);
  };

  if (!isOauth) return null;

  const runClaim = (
    body: { grant_id: string; request_id: string },
    // Fresh claims freeze the confirmation the user just approved so the
    // dialog body cannot shift while the request is in flight.
    freeze: NonNullable<typeof inFlightView>,
  ) => {
    if (credentialsStored !== true) return;
    // The account/org pair submitted with the claim must come from the same
    // payload the user reviewed; the server revalidates it against the live
    // profile and rejects a stale identity with 409.
    if (!data?.account_id || (!isOpenAI && !data.organization_id)) return;
    // Latch: a claim already in flight must never dispatch a second request.
    // The shared flag covers remounts; the ref covers same-tick repeats.
    if (claimInFlight || dispatchLatch.current) return;
    dispatchLatch.current = true;
    setClaimFeedback(null);
    setInFlightView(freeze);
    // Persist BEFORE dispatch: a reload while the request is in flight loses
    // the response, so the marker must already exist to keep the evidence.
    const op: PendingLimitResetOp = {
      upstream_id: upstream.id,
      account_id: data.account_id,
      organization_id: data.organization_id,
      grant_id: body.grant_id,
      request_id: body.request_id,
      started_at_unix_secs: Math.floor(Date.now() / 1000),
    };
    savePendingLimitResetOp(op);
    setPendingOp(op);
    claim.mutate(
      {
        upstreamId: upstream.id,
        body: {
          account_id: data.account_id,
          organization_id: data.organization_id,
          grant_id: body.grant_id,
          request_id: body.request_id,
        },
      },
      {
        onSuccess: (res) => {
          switch (res.result) {
            case 'reset':
            case 'already_used':
              clearPendingLimitResetOp(upstream.id);
              setPendingOp(null);
              setDialogOpen(false);
              if (res.usage_refresh === 'failed')
                toast.warning(couponClaimMessage(res));
              else toast.success(couponClaimMessage(res));
              break;
            case 'not_limited':
              clearPendingLimitResetOp(upstream.id);
              setPendingOp(null);
              if (isOpenAI) {
                setClaimFeedback({
                  title: 'No reset was needed',
                  message: couponClaimMessage(res, 'openai'),
                });
              } else {
                setDialogOpen(false);
                toast(couponClaimMessage(res));
              }
              break;
            case 'unknown':
              toast.error(
                'The provider did not confirm the reset. Open it again to check or dismiss it.',
              );
              break;
            default:
              clearPendingLimitResetOp(upstream.id);
              setPendingOp(null);
              if (isOpenAI) {
                setClaimFeedback({
                  title: 'Reset not applied',
                  message: couponClaimMessage(res, 'openai'),
                });
              } else {
                setDialogOpen(false);
                toast.error(
                  `Reset not applied: ${res.reason ?? 'the server declined it'}`,
                );
              }
          }
        },
        onError: (error) => {
          if (isUnknownClaimError(error)) {
            toast.error(
              'The provider did not confirm the reset. Open it again to check or dismiss it.',
            );
            return;
          }
          // Definite outcome: the server rejected the request without
          // consuming anything, so the marker is resolved.
          clearPendingLimitResetOp(upstream.id);
          setPendingOp(null);
          if (
            isOpenAI &&
            error instanceof ApiError &&
            error.status === 422 &&
            error.body &&
            typeof error.body === 'object' &&
            'error' in error.body &&
            error.body.error === 'provider_rejected'
          ) {
            const { reason, provider_status: providerStatus } = error.body as {
              reason?: unknown;
              provider_status?: unknown;
            };
            setClaimFeedback({
              title: 'OpenAI rejected the reset',
              message:
                typeof reason === 'string' && reason.trim()
                  ? reason
                  : typeof providerStatus === 'number'
                    ? `Provider status: HTTP ${providerStatus}.`
                    : 'No limit reset was spent.',
            });
            return;
          }
          setDialogOpen(false);
          if (error instanceof ApiError && error.status === 409) {
            toast.error(
              claimErrorReason(error) === 'stale_identity'
                ? 'Reset not applied: the account changed. Review the refreshed status.'
                : `Reset not applied: ${
                    claimErrorReason(error) ??
                    'the limit reset changed meanwhile'
                  }`,
            );
            return;
          }
          toast.error(
            error instanceof Error ? error.message : 'Reset request failed',
          );
        },
        onSettled: () => {
          dispatchLatch.current = false;
          setInFlightView(null);
        },
      },
    );
  };

  const dismissPendingOp = () => {
    clearPendingLimitResetOp(upstream.id);
    setPendingOp(null);
    setDismissArmed(false);
    setDialogOpen(false);
  };

  // The modal has exactly two surfaces. The pending-op surface appears only
  // once a claim's outcome is actually unknown — a marker persisted while a
  // fresh claim is still in flight (inFlightView set) must not swap the
  // confirmation the user is looking at.
  const pendingView = pendingOp != null && inFlightView == null;
  // While a fresh claim is in flight the dialog renders the frozen grant the
  // user confirmed; otherwise the live selection.
  const displayGrant = inFlightView?.grant ?? selected;
  const displayExpiry = displayGrant?.ends_at
    ? new Date(displayGrant.ends_at)
    : null;
  const displayBlocking = inFlightView ? null : selectedBlocking;
  const displayPresentation =
    inFlightView?.presentation ?? selectedPresentation;
  const displayEffects = inFlightView?.effects ?? selectedEffects;
  const displayAdvice = inFlightView ? inFlightView.advice : selectedAdvice;
  const historyOpen = surface === 'history' && inFlightView == null;
  const displayGrants = inFlightView?.grants ?? selectableGrants;
  const displayGroups = groupCouponGrants(displayGrants, provider);
  const displayGroup = displayGrant
    ? displayGroups.find(
        (group) => group.key === couponGroupKey(displayGrant, provider),
      )
    : null;
  const unlistedCount = isOpenAI
    ? Math.max(
        0,
        (inFlightView?.activeCount ?? ownedInventoryCount ?? 0) -
          displayGroups.reduce((count, group) => count + group.remaining, 0),
      )
    : 0;

  const ownedCount = inFlightView?.activeCount ?? ownedInventoryCount;
  const buttonCount =
    (!pendingOp || inFlightView != null) &&
    !loading &&
    !queryError &&
    eligible &&
    ownedCount != null &&
    ownedCount > 0
      ? ownedCount
      : null;
  const buttonLabel = pendingView
    ? 'Reset not confirmed'
    : buttonCount != null
      ? canClaim
        ? `Use a limit reset, ${buttonCount} left`
        : `Limit resets, ${buttonCount} left`
      : 'Past limit resets';
  // Expiry is said beside the button whenever a usable grant is at risk of
  // expiring unused (inside 24h or on/before the next natural reset).
  const expiryLabel =
    !suppressed && nudge?.expiresSoonAt != null
      ? `${ownedCount != null && ownedCount > 1 ? 'one expires' : 'expires'} ${formatWait(nudge.expiresSoonAt - nowMs)}`
      : null;

  const closeDialog = () => {
    setClaimFeedback(null);
    setDialogOpen(false);
    setSurface('history');
  };
  const historyButton = (
    <Button
      variant="ghost"
      disabled={claimInFlight}
      onClick={() => {
        setClaimFeedback(null);
        setSurface('history');
      }}
    >
      Past limit resets
    </Button>
  );
  // "5-hour limit" reads mid-sentence; "Weekly limit" needs a small letter.
  const emptied = (displayEffects?.rows ?? [])
    .filter((row) => row.effect === 'reset')
    .map((row) => couponRowName(row, providerFamily))
    .map((name) => name.charAt(0).toLowerCase() + name.slice(1));
  const leftAfter = Math.max(0, (ownedCount ?? 1) - 1);
  const confirmDisabledReason = claimInFlight
    ? undefined
    : !canClaim
      ? 'Your role cannot use a limit reset'
      : queryError
        ? 'Waiting for a current status'
        : loading
          ? 'Checking what is available'
          : !selected
            ? 'Choose a limit reset to continue'
            : !selectedUsable || !data
              ? 'This one cannot be used now'
              : undefined;

  const confirmClaim = () => {
    if (!selected || !selectedEffects || !data || !selectedUsable || queryError)
      return;
    runClaim(
      { grant_id: selected.id, request_id: newUuid() },
      {
        grant: structuredClone(selected),
        presentation: presentCoupon(selected, quotaWindows, observationOptions),
        effects: selectedEffects,
        advice: selectedAdvice ? { ...selectedAdvice } : null,
        grants: structuredClone(selectableGrants),
        activeCount: ownedCount ?? 0,
      },
    );
  };

  return (
    <>
      {renderTrigger ? (
        renderTrigger({
          onClick: openDialog,
          disabled: actionDisabled,
          loading: claimInFlight,
        })
      ) : (
        <span className="inline-flex flex-wrap items-center gap-x-3 gap-y-1">
          {expiryLabel && !pendingView ? (
            <span className="text-body-sm text-warn-text">{expiryLabel}</span>
          ) : null}
          <Button
            aria-haspopup="dialog"
            variant={
              buttonCount == null && !pendingView ? 'ghost' : 'secondary'
            }
            disabled={actionDisabled}
            loading={claimInFlight}
            onClick={openDialog}
          >
            {buttonLabel}
          </Button>
        </span>
      )}

      <Drawer
        open={dialogOpen && historyOpen}
        finalFocus={restoreFocus}
        onOpenChange={(open) => {
          if (!open) closeDialog();
        }}
        title="Past limit resets"
        description={upstream.name}
        width="md"
        footer={
          hasOwnedCoupons || pendingOp != null ? (
            <Button
              disabled={claimInFlight}
              onClick={() => setSurface('coupon')}
            >
              {pendingOp != null
                ? 'Review the unconfirmed reset'
                : 'Use a limit reset'}
            </Button>
          ) : undefined
        }
      >
        {hasOwnedCoupons ? null : (
          <p className="px-4 pt-4 text-body text-text-muted">
            {notConnected
              ? 'Connect this upstream to see whether it has limit resets left.'
              : queryError
                ? 'Could not check whether limit resets are left.'
                : credentialsStored === undefined ||
                    (resetsQ.isPending && !data)
                  ? 'Checking whether limit resets are left…'
                  : ownedInventoryCount === 0
                    ? 'This account has no limit resets left.'
                    : 'The provider does not say whether this account has limit resets.'}
          </p>
        )}
        <ResetHistoryPanel
          upstreamId={upstream.id}
          provider={providerFamily}
          open={dialogOpen}
        />
      </Drawer>

      {pendingView && pendingOp ? (
        <ImpactDialog
          open={dialogOpen && !historyOpen}
          finalFocus={restoreFocus}
          title={`Was a limit reset used on ${upstream.name}?`}
          description="cc-lb asked the provider to reset the limits, but got no clear answer. It does not ask again by itself."
          stops={
            dismissArmed
              ? [
                  'cc-lb forgets this request and offers limit resets again.',
                  'It does not undo a reset, and does not tell you whether one was spent.',
                ]
              : []
          }
          tone={dismissArmed ? 'danger' : 'neutral'}
          confirmLabel={
            dismissArmed ? 'Dismiss anyway' : 'Dismiss this request'
          }
          onConfirm={() =>
            dismissArmed ? dismissPendingOp() : setDismissArmed(true)
          }
          onCancel={closeDialog}
          footerStart={historyButton}
        >
          <Notice
            tone="warning"
            title="One limit reset may have been spent"
            action={
              <Button
                loading={resetsQ.isFetching}
                onClick={() => void resetsQ.refetch()}
              >
                Check again
              </Button>
            }
          >
            See past limit resets, or compare the limits with the time of the
            request. A different number of resets left does not prove it.
          </Notice>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-body-sm">
            <dt className="text-text-faint">Requested</dt>
            <dd className="text-text">
              <RelativeTime ts={pendingOp.started_at_unix_secs * 1000} />
            </dd>
            <dt className="text-text-faint">Request ID</dt>
            <dd className="font-mono text-caption leading-[1.125rem] text-text wrap-anywhere">
              {pendingOp.request_id}
            </dd>
          </dl>
        </ImpactDialog>
      ) : (
        <ImpactDialog
          open={dialogOpen && !historyOpen}
          finalFocus={restoreFocus}
          title={`Use a limit reset on ${upstream.name}?`}
          description={
            emptied.length > 0
              ? `${vendor} sets the ${joinNames(emptied)} back to 0% now, instead of when ${emptied.length === 1 ? 'it resets by itself' : 'they reset by themselves'}.`
              : `${vendor} sets a limit back to 0% now, instead of when it resets by itself.`
          }
          stops={[]}
          tone="neutral"
          confirmLabel="Use 1 limit reset"
          confirmDisabledReason={confirmDisabledReason}
          pending={claimInFlight}
          onCancel={closeDialog}
          onConfirm={confirmClaim}
          footerStart={historyButton}
        >
          {claimFeedback ? (
            <Notice tone="warning" title={claimFeedback.title} role="status">
              {claimFeedback.message}
            </Notice>
          ) : null}
          {queryError && !inFlightView ? (
            <Notice
              tone="danger"
              title="Could not load the limit resets"
              action={
                <Button
                  loading={resetsQ.isFetching}
                  onClick={() => void resetsQ.refetch()}
                >
                  Retry
                </Button>
              }
            >
              {resetsQ.error instanceof ApiError && resetsQ.error.status === 404
                ? 'This server does not support limit resets.'
                : resetsQ.error instanceof Error
                  ? resetsQ.error.message
                  : 'The request failed.'}
            </Notice>
          ) : null}
          {notConnected && !inFlightView ? (
            <Notice tone="warning" title="No account connected">
              Connect this upstream before using a limit reset.
            </Notice>
          ) : null}
          {loading && !inFlightView ? (
            <div role="status" aria-label="Checking limit resets">
              <Skeleton className="h-24" />
            </div>
          ) : null}
          {!inFlightView && data && !ember ? (
            <p className="text-body text-text-muted">
              The provider has not reported limit resets yet. cc-lb asks again
              with the next limit reading.
            </p>
          ) : null}
          {!inFlightView && data && ember && !eligible ? (
            <p className="text-body text-text-muted">
              This account cannot use limit resets.
            </p>
          ) : null}
          {!inFlightView && !selected && selectedGroupKey != null ? (
            <Notice tone="warning" title="That limit reset is gone">
              Choose another one to continue.
            </Notice>
          ) : null}

          {displayGroups.length > 1 ||
          unlistedCount > 0 ||
          (!displayGrant && displayGroups.length > 0) ? (
            <div className="flex flex-col gap-1.5">
              <span className="text-label text-text-muted">What it resets</span>
              <Select
                aria-label="What it resets"
                className="w-full"
                value={displayGroup?.key ?? ''}
                disabled={claimInFlight}
                onChange={(key) => {
                  const group = groups.find((item) => item.key === key);
                  if (!group) return;
                  setClaimFeedback(null);
                  setSelectedGroupKey(key);
                  setSelectedGrantId(
                    chooseCouponGroupGrant(group, readyGrants)?.id ?? null,
                  );
                }}
                placeholder="Choose a limit reset"
                options={[
                  ...displayGroups.map((group) => ({
                    value: group.key,
                    label: group.label,
                    hint: `${group.remaining} left`,
                  })),
                  ...(unlistedCount > 0
                    ? [
                        {
                          value: 'unlisted',
                          label: 'Kind not reported',
                          hint: `${unlistedCount} left`,
                          disabled: true,
                        },
                      ]
                    : []),
                ]}
              />
            </div>
          ) : !displayGroup && ember && eligible && !loading ? (
            <p className="text-body text-text-muted">
              This account has no limit resets left.
            </p>
          ) : null}

          {displayGrant ? (
            <>
              {displayBlocking ? (
                <Notice
                  tone="warning"
                  title="Not usable now"
                  action={
                    displayBlocking.surface ? (
                      <a
                        href={surfaceUrl}
                        target="_blank"
                        rel="noreferrer"
                        className={ANCHOR_CLASS}
                      >
                        Open {providerSurface}
                        <ExternalLink className="size-3.5" aria-hidden="true" />
                      </a>
                    ) : undefined
                  }
                >
                  {displayBlocking.text}
                </Notice>
              ) : cooldownActive && !inFlightView ? (
                <Notice tone="warning" title="Another reset was used recently">
                  {ember?.cooldown_until ? (
                    <>
                      The next one can be used{' '}
                      <RelativeTime ts={new Date(ember.cooldown_until)} />.
                    </>
                  ) : (
                    'Try again later.'
                  )}
                </Notice>
              ) : !selectedUsable && !inFlightView && eligible ? (
                <Notice tone="warning" title="Not usable now">
                  The provider has not confirmed the account or this limit
                  reset.
                </Notice>
              ) : displayAdvice && !claimFeedback ? (
                <Notice
                  tone="warning"
                  title={ADVICE_TITLES[displayAdvice.kind]}
                  role="status"
                >
                  {displayAdvice.message}
                </Notice>
              ) : null}

              {displayEffects ? (
                <CouponEffects
                  effects={displayEffects}
                  upstreamId={upstream.id}
                  provider={providerFamily}
                />
              ) : null}

              <p className="text-body text-text">
                This spends 1 limit reset for good.{' '}
                {ownedCount != null
                  ? leftAfter === 0
                    ? 'None is left after that.'
                    : `${leftAfter} ${leftAfter === 1 ? 'is' : 'are'} left after that.`
                  : null}
                <span className="block text-body-sm text-text-faint">
                  {displayExpiry ? (
                    <>
                      If you keep it, it expires{' '}
                      <RelativeTime ts={displayExpiry} />.
                    </>
                  ) : (
                    'The provider does not say when it expires.'
                  )}
                </span>
              </p>

              <details className="group">
                <summary className="flex min-h-11 w-fit cursor-pointer list-none items-center gap-1.5 rounded-xs text-body-sm font-medium text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8 [&::-webkit-details-marker]:hidden">
                  <ChevronRight
                    className="-ml-1 size-4 transition-transform group-open:rotate-90 motion-reduce:transition-none"
                    strokeWidth={1.75}
                    aria-hidden="true"
                  />
                  Technical details
                </summary>
                <dl className="grid gap-x-4 gap-y-1.5 pt-1 text-body-sm sm:grid-cols-[8rem_minmax(0,1fr)]">
                  <DetailLine label="Name at provider">
                    {displayGrant.label}
                  </DetailLine>
                  <DetailLine label="Covers">
                    {displayGrant.openai_credit?.reset_type ===
                    'codex_rate_limits'
                      ? 'Main Codex limits'
                      : couponScopeLabel(displayGrant)}
                    {displayGrant.clears.length > 0 ? (
                      <span className="ml-2 font-mono text-caption text-text-faint">
                        {displayGrant.clears.join(', ')}
                      </span>
                    ) : null}
                  </DetailLine>
                  {displayGrant.openai_credit?.description ? (
                    <DetailLine label="Description">
                      {displayGrant.openai_credit.description}
                    </DetailLine>
                  ) : null}
                  {displayGrant.openai_credit ? (
                    <DetailLine label="This plan">
                      {displayGrant.openai_credit.is_supported_by_plan === true
                        ? 'Supported'
                        : displayGrant.openai_credit.is_supported_by_plan ===
                            false
                          ? 'Not supported'
                          : 'Not reported'}
                    </DetailLine>
                  ) : null}
                  {displayPresentation ? (
                    <DetailLine label="Readings">
                      {[
                        ...displayPresentation.targets,
                        ...displayPresentation.fullNonTargets,
                      ].map((reading) => (
                        <span key={reading.window} className="block">
                          {reading.label}: {couponUsageLabel(reading)}
                        </span>
                      ))}
                    </DetailLine>
                  ) : null}
                  {displayGroup && displayGroup.grants.length > 1 ? (
                    <DetailLine label="Which one">
                      The usable one that expires first
                    </DetailLine>
                  ) : null}
                  <DetailLine label="ID">
                    <span className="font-mono text-caption">
                      {displayGrant.id}
                    </span>
                  </DetailLine>
                </dl>
                <a
                  href={surfaceUrl}
                  target="_blank"
                  rel="noreferrer"
                  className={cx(ANCHOR_CLASS, 'mt-3 text-body-sm')}
                >
                  Manage on {providerSurface}
                  <ExternalLink className="size-3.5" aria-hidden="true" />
                </a>
              </details>
            </>
          ) : null}
        </ImpactDialog>
      )}
    </>
  );
}

function joinNames(names: readonly string[]): string {
  return names.length < 2
    ? names.join('')
    : `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`;
}

function DetailLine({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <>
      <dt className="text-text-faint">{label}</dt>
      <dd className="min-w-0 text-text wrap-anywhere max-sm:mb-1">
        {children}
      </dd>
    </>
  );
}
