import type { ReactNode } from 'react';
import { DetailSection } from '../../components/ui/DetailPane';
import { HelpIcon } from '../../components/ui/HelpIcon';
import { PermissionState } from '../../components/ui/PermissionState';
import {
  cx,
  EmptyState,
  SegmentedControl,
  Skeleton,
} from '../../components/ui/primitives';
import { isPermissionDenied, type UsageBucket } from '../../lib/api';
import { formatCostMicrosInteger, formatCount } from '../../lib/format';
import {
  usePreviewInstallation,
  useProviderScope,
} from '../../lib/previewControls';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../../lib/pricingCompleteness';
import { PROVIDER_LABELS } from '../../lib/providers';
import { useUpstreams, useUsage } from '../../lib/queries';
import {
  TIME_PRESET_OPTIONS,
  type TimePreset,
  useSharedTimeRange,
} from '../../lib/timePresets';

type AggregatedUsage = {
  requests: number;
  input: number;
  output: number;
  errors: number;
  cost: number;
} & ReturnType<typeof sumBucketPricing>;

function aggregateBuckets(buckets: readonly UsageBucket[]): AggregatedUsage {
  const totals = buckets.reduce(
    (sum, bucket) => ({
      requests: sum.requests + (bucket.request_count ?? 0),
      input:
        sum.input +
        (bucket.input_tokens ?? 0) +
        (bucket.cache_creation_input_tokens ?? 0) +
        (bucket.cache_read_input_tokens ?? 0),
      output: sum.output + (bucket.output_tokens ?? 0),
      errors: sum.errors + (bucket.error_count ?? 0),
      cost: sum.cost + (bucket.virtual_cost_micros ?? 0),
    }),
    { requests: 0, input: 0, output: 0, errors: 0, cost: 0 },
  );
  return { ...totals, ...sumBucketPricing(buckets) };
}

function RangeControl({
  range,
  onChange,
}: {
  range: TimePreset;
  onChange: (next: TimePreset) => void;
}) {
  return (
    <SegmentedControl<TimePreset>
      ariaLabel="Usage time range"
      value={range}
      options={TIME_PRESET_OPTIONS}
      onChange={onChange}
      className="max-md:grid max-md:w-full max-md:grid-cols-4"
    />
  );
}

const USAGE_HELP_TEXT =
  'Shared time range with Overview. Recorded input includes observed cache-read and cache-creation tokens; cache policies differ by provider, so no combined cache-miss rate is inferred.';

export function PrincipalsActivity({
  principalId,
  logsAction,
}: {
  principalId: string;
  logsAction?: ReactNode;
}) {
  const installation = usePreviewInstallation();
  const inventory = useUpstreams();
  const { scope } = useProviderScope();
  const { range, setRange } = useSharedTimeRange();
  const providers =
    scope === 'all'
      ? installation.providers
      : installation.providers.includes(scope)
        ? [scope]
        : [];
  const query = useUsage(
    range,
    range === '7d' || range === '24h' ? 'hour' : 'minute',
    'provider',
    undefined,
    'totals',
    {
      providers: scope === 'all' ? undefined : [scope],
      principalId,
    },
  );

  const seriesBuckets = query.data?.series ?? [];
  const totalsByProvider = new Map(
    seriesBuckets.map((series) => [
      series.key,
      aggregateBuckets(series.buckets),
    ]),
  );

  const activeProviders = providers
    .map((provider) => ({
      provider,
      label: PROVIDER_LABELS[provider],
      totals: totalsByProvider.get(provider),
    }))
    .filter(
      (
        entry,
      ): entry is {
        provider: (typeof providers)[number];
        label: string;
        totals: AggregatedUsage;
      } => entry.totals !== undefined,
    );

  const allBuckets = seriesBuckets.flatMap((series) => series.buckets);
  const grandTotals =
    allBuckets.length > 0 ? aggregateBuckets(allBuckets) : null;
  const idleProviderCount = providers.length - activeProviders.length;

  const grandErrorRate =
    grandTotals && grandTotals.requests > 0
      ? `${((grandTotals.errors / grandTotals.requests) * 100).toFixed(1)}%`
      : null;

  return (
    <DetailSection
      span="full"
      title="Usage"
      titleAddon={<HelpIcon label="Usage details" text={USAGE_HELP_TEXT} />}
      action={
        <div className="flex flex-wrap items-center justify-end gap-3 max-md:w-full">
          {logsAction}
          <RangeControl range={range} onChange={setRange} />
        </div>
      }
    >
      {/* Per-provider usage needs both the usage read and the upstream inventory. */}
      {isPermissionDenied(query.error) ||
      isPermissionDenied(inventory.error) ? (
        <PermissionState headingLevel={3} />
      ) : installation.mode === 'unknown' ? (
        <p role="status" className="text-body-sm text-text-muted">
          {installation.stale
            ? 'Provider inventory unavailable.'
            : 'Loading providers…'}
        </p>
      ) : !providers.length ? (
        <EmptyState title="No providers configured" />
      ) : query.isError ? (
        <p role="alert" className="text-body-sm text-danger-text">
          Provider consumption unavailable.
        </p>
      ) : query.isPending ? (
        <Skeleton className="h-24 w-full" />
      ) : !grandTotals || activeProviders.length === 0 ? (
        <p className="text-body-sm text-text-muted">
          No recorded activity in this range.
        </p>
      ) : (
        <div className="space-y-2.5">
          {/* U1: Metric-primary 4 columns with aligned provider row baselines,
              fixed '/' input/output split, quiet zero-error rows, and whole-dollar cost. */}
          <div
            data-testid="principal-usage-columns"
            className="grid grid-cols-2 gap-y-6 border-y border-row py-5 @2xl:grid-cols-4"
          >
            {/* 1. Requests (inline proportional bar keeps row height aligned with siblings) */}
            <div className="flex min-w-0 flex-col gap-3.5 pr-4 @2xl:pr-5">
              <div>
                <div className="text-caption text-text-faint">Requests</div>
                <div className="mt-0.5 text-display tabular-nums text-text">
                  {formatCount(grandTotals.requests)}
                </div>
              </div>
              <div className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-x-2.5 gap-y-1.5 text-body-sm">
                {activeProviders.map(({ provider, label, totals }) => {
                  const pct =
                    grandTotals.requests > 0
                      ? Math.round(
                          (totals.requests / grandTotals.requests) * 100,
                        )
                      : 0;
                  return (
                    <div
                      key={`${principalId}-${provider}-req`}
                      data-testid="usage-row-req"
                      className="col-span-3 grid min-h-7 grid-cols-subgrid items-center"
                    >
                      <span className="truncate text-text-muted">{label}</span>
                      <span
                        aria-hidden="true"
                        className="h-[3px] w-12 overflow-hidden rounded-xs bg-progress-track"
                      >
                        <span
                          className="block h-full rounded-xs bg-ok"
                          style={{ width: `${pct}%` }}
                        />
                      </span>
                      <span className="text-right tabular-nums text-text">
                        {formatCount(totals.requests)}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* 2. Input / output: shared parent grid fixes '/' vertically; both sides right-aligned */}
            <div className="flex min-w-0 flex-col gap-3.5 border-l border-row pl-4 @2xl:px-5">
              <div>
                <div className="flex items-baseline justify-between gap-2 text-caption text-text-faint">
                  <span>Input / output</span>
                  <span className="font-mono text-caption text-text-faint/75">
                    in / out
                  </span>
                </div>
                <div className="mt-0.5 text-display tabular-nums text-text">
                  {formatCount(grandTotals.input + grandTotals.output)}
                </div>
              </div>
              <div
                data-testid="principal-usage-io-grid"
                className="grid grid-cols-[minmax(0,1fr)_auto_auto_auto] items-center gap-y-1.5 text-body-sm"
              >
                {activeProviders.map(({ provider, label, totals }) => (
                  <div
                    key={`${principalId}-${provider}-tok`}
                    data-testid="usage-row-io"
                    className="col-span-4 grid min-h-7 grid-cols-subgrid items-center"
                  >
                    <span className="truncate pr-2.5 text-text-muted">
                      {label}
                    </span>
                    <span
                      data-testid="usage-io-in"
                      className="text-right tabular-nums text-text"
                    >
                      {formatCount(totals.input)}
                    </span>
                    <span
                      data-testid="usage-io-sep"
                      aria-hidden="true"
                      className="px-1.5 text-center text-text-faint/70 select-none"
                    >
                      /
                    </span>
                    <span
                      data-testid="usage-io-out"
                      className="text-right tabular-nums text-text-muted"
                    >
                      {formatCount(totals.output)}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* 3. Errors: fixed 2-col count + rate; quiet 0 without redundant 0.0% */}
            <div className="flex min-w-0 flex-col gap-3.5 pr-4 @2xl:border-l @2xl:border-row @2xl:px-5">
              <div>
                <div className="text-caption text-text-faint">Errors</div>
                <div className="mt-0.5 flex items-baseline gap-1.5 tabular-nums">
                  <span
                    className={cx(
                      'text-display',
                      grandTotals.errors > 0 ? 'text-warn-text' : 'text-text',
                    )}
                  >
                    {formatCount(grandTotals.errors)}
                  </span>
                  {grandTotals.errors > 0 && grandErrorRate ? (
                    <span className="text-caption text-text-faint">
                      {grandErrorRate}
                    </span>
                  ) : null}
                </div>
              </div>
              <div className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-x-2 gap-y-1.5 text-body-sm">
                {activeProviders.map(({ provider, label, totals }) => {
                  const rateText =
                    totals.errors > 0 && totals.requests > 0
                      ? `${((totals.errors / totals.requests) * 100).toFixed(1)}%`
                      : '';
                  return (
                    <div
                      key={`${principalId}-${provider}-err`}
                      data-testid="usage-row-err"
                      className="col-span-3 grid min-h-7 grid-cols-subgrid items-center"
                    >
                      <span className="truncate text-text-muted">{label}</span>
                      <span
                        className={cx(
                          'text-right tabular-nums',
                          totals.errors > 0
                            ? 'text-warn-text'
                            : 'text-text-faint',
                        )}
                      >
                        {formatCount(totals.errors)}
                      </span>
                      <span className="text-right text-caption tabular-nums text-text-faint">
                        {rateText}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* 4. Est. catalog cost: whole dollars only (exact 6-decimal micros on hover) */}
            <div className="flex min-w-0 flex-col gap-3.5 border-l border-row pl-4 @2xl:pl-5">
              <div>
                <div className="text-caption text-text-faint">
                  Est. catalog cost
                </div>
                <div className="mt-0.5 flex items-baseline gap-1.5 tabular-nums">
                  <span
                    data-testid="principal-usage-total-cost"
                    title={
                      isIndeterminatePricing(grandTotals.pricing_completeness)
                        ? undefined
                        : `Exact: $${(grandTotals.cost / 1_000_000).toFixed(6)}${grandTotals.pricing_completeness === 'partial' ? '+' : ''}`
                    }
                    className="text-display text-text"
                  >
                    {isIndeterminatePricing(grandTotals.pricing_completeness)
                      ? '—'
                      : `${formatCostMicrosInteger(grandTotals.cost)}${grandTotals.pricing_completeness === 'partial' ? '+' : ''}`}
                  </span>
                  {isIndeterminatePricing(grandTotals.pricing_completeness) ||
                  grandTotals.pricing_completeness === 'partial' ? (
                    <span className="truncate text-caption text-text-faint">
                      {pricingQualifier(grandTotals)}
                    </span>
                  ) : null}
                </div>
              </div>
              <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2.5 gap-y-1.5 text-body-sm">
                {activeProviders.map(({ provider, label, totals }) => {
                  const indeterminate = isIndeterminatePricing(
                    totals.pricing_completeness,
                  );
                  const suffix =
                    totals.pricing_completeness === 'partial' ? '+' : '';
                  const costText = indeterminate
                    ? '—'
                    : `${formatCostMicrosInteger(totals.cost)}${suffix}`;
                  const exactTitle = indeterminate
                    ? undefined
                    : `Exact: $${(totals.cost / 1_000_000).toFixed(6)}${suffix}`;
                  return (
                    <div
                      key={`${principalId}-${provider}-cost`}
                      data-testid="usage-row-cost"
                      className="col-span-2 grid min-h-7 grid-cols-subgrid items-center"
                    >
                      <span className="truncate text-text-muted">{label}</span>
                      <span
                        title={exactTitle}
                        className="text-right tabular-nums text-text"
                      >
                        {costText}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          </div>

          {idleProviderCount > 0 ? (
            <p className="text-caption text-text-faint">
              {idleProviderCount} other configured{' '}
              {idleProviderCount === 1 ? 'provider' : 'providers'} had no
              activity in {range}.
            </p>
          ) : null}
        </div>
      )}
    </DetailSection>
  );
}
