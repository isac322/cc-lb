import { Button as SdkButton } from '@ui-sdk/react/button';
import { Ticket } from 'lucide-react';
import type { QuotaSnapshot } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import type { CouponInventory } from '../../lib/couponInventory';
import type { CouponNudge } from '../../lib/couponNudge';
import { capabilitiesOf } from '../../lib/providers';
import { type Upstream, useUpstreamOAuthStatus } from '../../lib/queries';
import { cx, Skeleton } from '../ui/primitives';
import { LimitResetAction } from './LimitResetAction';

interface Props {
  upstream: Upstream;
  inventory?: CouponInventory;
  loading?: boolean;
  nudge?: CouponNudge | null;
}

/** One table-level owner survives row reordering and collapsed-list changes. */
export function UpstreamCouponAction({
  upstream,
  windows,
  onOpenChange,
  initialOwnedCount,
  returnFocus,
}: {
  upstream: Upstream;
  windows: readonly QuotaSnapshot[];
  onOpenChange: (open: boolean) => void;
  initialOwnedCount: number | null;
  returnFocus: HTMLButtonElement;
}) {
  const credential = useUpstreamOAuthStatus(upstream.id);
  return (
    <LimitResetAction
      upstream={upstream}
      credentialsStored={credential.data?.has_credentials}
      quotaWindows={windows}
      defaultOpen
      initialOwnedCount={initialOwnedCount}
      returnFocus={returnFocus}
      onOpenChange={onOpenChange}
      renderTrigger={() => null}
    />
  );
}

export function UpstreamCouponTrigger({
  upstream,
  inventory,
  loading,
  nudge,
  onClick,
  disabled = false,
}: Props & {
  onClick: (trigger: HTMLButtonElement) => void;
  disabled?: boolean;
}) {
  const can = useOrdinaryPermission();
  if (
    !can('upstreams:read_account') ||
    !capabilitiesOf(upstream.kind).limitReset
  ) {
    return null;
  }
  const count = inventory?.total ?? null;
  const summary =
    loading && count === null
      ? 'loading'
      : count === null
        ? 'unknown'
        : `${count}`;
  const breakdown = inventory?.groups
    .map((group) => `${group.label}: ${group.resets}`)
    .join(' · ');
  const activeNudge = nudge?.kind === 'expiry' ? nudge : null;
  const expiresSoon = activeNudge != null;
  const toneClass = expiresSoon
    ? 'border-warn/40 bg-warn/12 px-1.5 py-0.5 text-warn-text hover:bg-warn/20'
    : 'border-transparent px-1 py-1 text-text-muted hover:bg-overlay-5 hover:text-text';
  const tooltip =
    [activeNudge?.detail, breakdown].filter(Boolean).join(' · ') ||
    (count === null ? 'Coupon inventory not reported' : 'No active coupons');
  const ariaLabel = `Coupons for ${upstream.name}: ${summary}${
    activeNudge?.label ? `, ${activeNudge.label}` : ''
  }`;
  return (
    <SdkButton
      aria-label={ariaLabel}
      aria-haspopup="dialog"
      className={cx(
        'inline-flex w-auto items-center justify-center gap-1 rounded-sm border text-caption tabular-nums transition-colors focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        toneClass,
        disabled && 'control-disabled',
      )}
      data-expires-soon={expiresSoon ? 'true' : undefined}
      data-nudge={
        count !== null ? (expiresSoon ? 'expiry' : 'quiet') : undefined
      }
      data-testid="upstream-coupons"
      disabled={disabled}
      render={<button onClick={(event) => onClick(event.currentTarget)} />}
      title={tooltip}
      type="button"
    >
      <Ticket
        aria-hidden="true"
        className="size-3.5 shrink-0"
        strokeWidth={1.75}
      />
      {loading && count === null ? (
        <Skeleton className="h-3 w-5" />
      ) : (
        <span aria-hidden="true">{count === null ? '—' : `×${count}`}</span>
      )}
    </SdkButton>
  );
}
