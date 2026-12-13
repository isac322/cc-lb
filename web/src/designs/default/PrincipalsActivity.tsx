import type { ReactNode } from 'react';
import { DetailSection } from '../../components/ui/DetailPane';
import { HelpIcon } from '../../components/ui/HelpIcon';
import {
  cx,
  EmptyState,
  SegmentedControl,
  Skeleton,
} from '../../components/ui/primitives';
import type { UsageBucket } from '../../lib/api';
import { formatCostMicros, formatCount } from '../../lib/format';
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
import { useUsage } from '../../lib/queries';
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
      {installation.mode === 'unknown' ? (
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
          {/* U1: Metric-primary 4 columns without bordered table chrome. */}
          <div
            data-testid="principal-usage-columns"
            className="grid grid-cols-2 gap-y-5 border-y border-row py-4 @2xl:grid-cols-4"
          >
            {/* 1. Requests (with zero-based share bar per provider) */}
            <div className="flex min-w-0 flex-col gap-3 pr-4 @2xl:pr-5">
              <div>
                <div className="text-caption text-text-faint">Requests</div>
                <div className="mt-0.5 text-display tabular-nums text-text">
                  {formatCount(grandTotals.requests)}
                </div>
              </div>
              <div className="flex flex-col gap-2">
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
                      className="flex flex-col gap-1"
                    >
                      <div className="flex items-baseline justify-between gap-2 text-body-sm">
                        <span className="truncate text-text-muted">
                          {label}
                        </span>
                        <span className="shrink-0 tabular-nums text-text">
                          {formatCount(totals.requests)}
                        </span>
                      </div>
                      <div
                        aria-hidden="true"
                        className="h-[3px] w-full overflow-hidden rounded-xs bg-progress-track"
                      >
                        <div
                          className="h-full rounded-xs bg-ok"
                          style={{ width: `${pct}%` }}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>

            {/* 2. Input / output */}
            <div className="flex min-w-0 flex-col gap-3 border-l border-row pl-4 @2xl:px-5">
              <div>
                <div className="text-caption text-text-faint">
                  Input / output
                </div>
                <div className="mt-0.5 text-display tabular-nums text-text">
                  {formatCount(grandTotals.input + grandTotals.output)}
                </div>
              </div>
              <div className="flex flex-col gap-2">
                {activeProviders.map(({ provider, label, totals }) => (
                  <div
                    key={`${principalId}-${provider}-tok`}
                    className="flex items-baseline justify-between gap-2 text-body-sm"
                  >
                    <span className="truncate text-text-muted">{label}</span>
                    <span className="shrink-0 tabular-nums text-text-muted">
                      {formatCount(totals.input)} / {formatCount(totals.output)}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* 3. Errors */}
            <div className="flex min-w-0 flex-col gap-3 pr-4 @2xl:border-l @2xl:border-row @2xl:px-5">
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
                  {grandErrorRate ? (
                    <span className="text-caption text-text-faint">
                      {grandErrorRate}
                    </span>
                  ) : null}
                </div>
              </div>
              <div className="flex flex-col gap-2">
                {activeProviders.map(({ provider, label, totals }) => (
                  <div
                    key={`${principalId}-${provider}-err`}
                    className="flex items-baseline justify-between gap-2 text-body-sm"
                  >
                    <span className="truncate text-text-muted">{label}</span>
                    <span
                      className={cx(
                        'shrink-0 tabular-nums',
                        totals.errors > 0
                          ? 'text-warn-text'
                          : 'text-text-faint',
                      )}
                    >
                      {formatCount(totals.errors)}
                      {totals.requests > 0
                        ? ` · ${((totals.errors / totals.requests) * 100).toFixed(1)}%`
                        : ''}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* 4. Est. catalog cost */}
            <div className="flex min-w-0 flex-col gap-3 border-l border-row pl-4 @2xl:pl-5">
              <div>
                <div className="text-caption text-text-faint">
                  Est. catalog cost
                </div>
                <div
                  data-testid="principal-usage-total-cost"
                  className="mt-0.5 text-display tabular-nums text-text"
                >
                  {isIndeterminatePricing(grandTotals.pricing_completeness)
                    ? '—'
                    : `${formatCostMicros(grandTotals.cost)}${grandTotals.pricing_completeness === 'partial' ? '+' : ''}`}
                </div>
                {isIndeterminatePricing(grandTotals.pricing_completeness) ||
                grandTotals.pricing_completeness === 'partial' ? (
                  <p className="mt-0.5 text-caption text-text-faint">
                    {pricingQualifier(grandTotals)}
                  </p>
                ) : null}
              </div>
              <div className="flex flex-col gap-2">
                {activeProviders.map(({ provider, label, totals }) => {
                  const costText = isIndeterminatePricing(
                    totals.pricing_completeness,
                  )
                    ? '—'
                    : `${formatCostMicros(totals.cost)}${totals.pricing_completeness === 'partial' ? '+' : ''}`;
                  return (
                    <div
                      key={`${principalId}-${provider}-cost`}
                      className="flex items-baseline justify-between gap-2 text-body-sm"
                    >
                      <span className="truncate text-text-muted">{label}</span>
                      <span className="shrink-0 tabular-nums text-text">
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
