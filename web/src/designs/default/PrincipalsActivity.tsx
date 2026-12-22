import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { RangeControl } from '../../components/kit/RangeControl';
import { RANGE_LABEL, rangeStep } from '../../components/principals/page/model';
import { useUsageRange } from '../../components/principals/page/useUsageRange';
import { DetailSection } from '../../components/ui/DetailPane';
import { HelpIcon } from '../../components/ui/HelpIcon';
import { PermissionState } from '../../components/ui/PermissionState';
import { ProviderLogo } from '../../components/ui/ProviderLogo';
import {
  Button,
  cx,
  EmptyState,
  Notice,
  Skeleton,
} from '../../components/ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../components/ui/Table';
import { isPermissionDenied, type UsageBucket } from '../../lib/api';
import { cacheHitRatio } from '../../lib/format';
import { logsLink } from '../../lib/links';
import { useNumbers } from '../../lib/numbers';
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
import { TIME_PRESET_OPTIONS, type TimePreset } from '../../lib/timePresets';

function aggregate(buckets: readonly UsageBucket[]) {
  let requests = 0;
  let errors = 0;
  let uncached = 0;
  let cacheWrite = 0;
  let cacheRead = 0;
  let output = 0;
  let cost = 0;
  for (const bucket of buckets) {
    requests += bucket.request_count ?? 0;
    errors += bucket.error_count ?? 0;
    uncached += bucket.input_tokens ?? 0;
    cacheWrite += bucket.cache_creation_input_tokens ?? 0;
    cacheRead += bucket.cache_read_input_tokens ?? 0;
    output += bucket.output_tokens ?? 0;
    cost += bucket.virtual_cost_micros ?? 0;
  }
  return {
    requests,
    errors,
    input: uncached + cacheWrite + cacheRead,
    output,
    cacheHit: cacheHitRatio({
      input_tokens: uncached,
      cache_creation_input_tokens: cacheWrite,
      cache_read_input_tokens: cacheRead,
    }),
    cost,
    pricing: sumBucketPricing(buckets),
  };
}

const LINK_CLASS =
  'rounded-xs underline-offset-4 decoration-text-faint hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** On touch the link itself is 44px tall; the margins give the space back. */
const ROW_LINK_CLASS =
  'inline-flex items-center self-start align-middle max-lg:-my-3 max-lg:min-h-11';

function Figure({
  label,
  value,
  exact,
  caption,
  tone,
  to,
  'data-testid': testId,
}: {
  label: string;
  value: ReactNode;
  exact?: string;
  caption?: ReactNode;
  tone?: 'warn';
  to: ReturnType<typeof logsLink>;
  'data-testid'?: string;
}) {
  return (
    <div className="relative flex min-w-0 flex-col gap-1">
      <dt className="text-caption text-text-faint">{label}</dt>
      <dd className="min-w-0">
        <Link
          {...to}
          title={exact}
          data-testid={testId}
          className={cx(
            LINK_CLASS,
            // The whole figure is the target, label and caption included.
            'inline-block min-h-8 text-figure tabular-nums after:absolute after:inset-0',
            tone === 'warn' ? 'text-warn-text' : 'text-text',
          )}
        >
          {value}
          <span className="sr-only">, open in Logs</span>
        </Link>
        {caption ? (
          <div className="mt-0.5 text-body-sm text-text-muted tabular-nums">
            {caption}
          </div>
        ) : null}
      </dd>
    </div>
  );
}

// Below 48rem of section width each provider is a block of labelled figures.
const BLOCK_CELL =
  '@max-3xl:flex @max-3xl:min-w-0 @max-3xl:flex-col @max-3xl:p-0! @max-3xl:text-left';

function CellLabel({ children }: { children: ReactNode }) {
  return (
    <span className="text-caption text-text-faint @3xl:hidden">{children}</span>
  );
}

const HELP =
  'Tokens in include cached tokens. Cache hit is the share of tokens in that came from a prompt cache. Cost is what the same use would cost at API list prices, not what you pay for a subscription.';

export function PrincipalsActivity({ principalId }: { principalId: string }) {
  const installation = usePreviewInstallation();
  const inventory = useUpstreams();
  const numbers = useNumbers();
  const { scope } = useProviderScope();
  const { range, setRange } = useUsageRange();
  const providers =
    scope === 'all'
      ? installation.providers
      : installation.providers.includes(scope)
        ? [scope]
        : [];
  const query = useUsage(
    range,
    rangeStep(range),
    'provider',
    undefined,
    'totals',
    { providers: scope === 'all' ? undefined : [scope], principalId },
  );
  // Requests refused before an upstream was chosen belong to no provider.
  const everything = useUsage(
    range,
    rangeStep(range),
    'none',
    undefined,
    'totals',
    { providers: scope === 'all' ? undefined : [scope], principalId },
  );
  const series = query.data?.series ?? [];
  const byProvider = new Map(
    series.map((entry) => [entry.key, aggregate(entry.buckets)]),
  );
  const rows = providers.flatMap((provider) => {
    const totals = byProvider.get(provider);
    return totals ? [{ provider, totals }] : [];
  });
  const idle = providers.filter((provider) => !byProvider.has(provider));
  const routed = aggregate(series.flatMap((entry) => entry.buckets));
  const total = everything.data
    ? aggregate(everything.data.series.flatMap((entry) => entry.buckets))
    : routed;
  const unrouted = {
    requests: total.requests - routed.requests,
    errors: total.errors - routed.errors,
  };

  const errorRate = (totals: { errors: number; requests: number }) =>
    totals.requests > 0 ? totals.errors / totals.requests : 0;
  const costText = (totals: ReturnType<typeof aggregate>) =>
    isIndeterminatePricing(totals.pricing.pricing_completeness)
      ? '-'
      : numbers.cost(totals.cost);
  const exactCost = (totals: ReturnType<typeof aggregate>) =>
    isIndeterminatePricing(totals.pricing.pricing_completeness)
      ? undefined
      : `$${(totals.cost / 1e6).toFixed(6)}`;

  const body = () => {
    // Per-provider usage needs both the usage read and the upstream inventory.
    if (
      isPermissionDenied(query.error) ||
      isPermissionDenied(inventory.error)
    ) {
      return <PermissionState headingLevel={4} />;
    }
    if (installation.mode === 'unknown' && installation.stale) {
      return (
        <Notice
          tone="danger"
          title="The list of upstreams could not be loaded"
          action={
            <Button onClick={() => void inventory.refetch()}>Retry</Button>
          }
        />
      );
    }
    if (query.isError && query.data === undefined) {
      return (
        <Notice
          tone="danger"
          title="Usage could not be loaded"
          action={<Button onClick={() => void query.refetch()}>Retry</Button>}
        />
      );
    }
    if (
      installation.mode === 'unknown' ||
      (providers.length > 0 && (query.isPending || everything.isPending))
    ) {
      return (
        <div
          aria-busy="true"
          className="grid grid-cols-2 gap-x-6 gap-y-6 @lg:grid-cols-3 @2xl:grid-cols-5"
        >
          {['requests', 'errors', 'tokens', 'cache', 'cost'].map((figure) => (
            <div key={figure} className="flex flex-col gap-2">
              <Skeleton className="h-3 w-16" />
              <Skeleton className="h-7 w-24" />
              <Skeleton className="h-3 w-20" />
            </div>
          ))}
        </div>
      );
    }
    if (providers.length === 0) {
      return (
        <EmptyState
          headingLevel={4}
          title="No upstream yet"
          description="Usage appears here once an upstream serves requests from this principal."
        />
      );
    }
    if (total.requests === 0) {
      return (
        <p className="border-y border-row py-3.5 text-body text-text-muted">
          No requests in the {RANGE_LABEL[range]}.
        </p>
      );
    }
    const link = (extra: Parameters<typeof logsLink>[0] = {}) =>
      logsLink({ principal: principalId, range, ...extra });
    const qualifier = pricingQualifier(total.pricing);
    return (
      <div className="flex flex-col gap-7">
        {query.isError ? (
          <p role="status" className="text-body-sm text-warn-text">
            Could not refresh. These are the last figures read.
          </p>
        ) : null}
        <dl
          data-testid="principal-usage-columns"
          className="grid grid-cols-2 gap-x-6 gap-y-6 @lg:grid-cols-3 @2xl:grid-cols-5"
        >
          <Figure
            label="Requests"
            value={numbers.compact(total.requests)}
            exact={numbers.exact(total.requests)}
            to={link()}
          />
          <Figure
            label="Errors"
            value={numbers.compact(total.errors)}
            exact={numbers.exact(total.errors)}
            tone={errorRate(total) >= 0.05 ? 'warn' : undefined}
            caption={
              total.errors > 0
                ? `${numbers.share(errorRate(total))} of requests`
                : 'none'
            }
            to={link({ status: 'errors' })}
          />
          <Figure
            label="Tokens in"
            value={numbers.compact(total.input)}
            exact={numbers.exact(total.input)}
            caption={
              <span title={numbers.exact(total.output)}>
                {numbers.compact(total.output)} out
              </span>
            }
            to={link()}
          />
          <Figure
            label="Cache hit"
            value={
              total.cacheHit === null ? '-' : numbers.share(total.cacheHit)
            }
            caption={
              total.cacheHit === null ? 'no prompt tokens' : 'of tokens in'
            }
            to={link()}
          />
          <Figure
            label="Cost"
            data-testid="principal-usage-total-cost"
            value={costText(total)}
            exact={exactCost(total)}
            caption={qualifier ?? 'at API prices'}
            to={link()}
          />
        </dl>
        <Table aria-label="Usage by provider" className="@max-3xl:block">
          <TableHead sticky={false} className="@max-3xl:sr-only">
            <tr>
              <TableHeadCell>Provider</TableHeadCell>
              <TableHeadCell numeric>Requests</TableHeadCell>
              <TableHeadCell numeric>Errors</TableHeadCell>
              <TableHeadCell numeric>Tokens in</TableHeadCell>
              <TableHeadCell numeric>Tokens out</TableHeadCell>
              <TableHeadCell numeric>Cache hit</TableHeadCell>
              <TableHeadCell numeric>Cost</TableHeadCell>
            </tr>
          </TableHead>
          <tbody className="@max-3xl:block @max-3xl:border-t @max-3xl:border-row">
            {rows.map(({ provider, totals }) => (
              <TableRow
                key={provider}
                data-testid="usage-provider-row"
                className="@max-3xl:grid @max-3xl:h-auto @max-3xl:grid-cols-2 @max-3xl:gap-x-6 @max-3xl:gap-y-3 @max-3xl:py-4 @lg:@max-3xl:grid-cols-3 @2xl:@max-3xl:grid-cols-6"
              >
                <TableCell className={cx(BLOCK_CELL, '@max-3xl:col-span-full')}>
                  <Link
                    {...link({ provider })}
                    className={cx(
                      LINK_CLASS,
                      ROW_LINK_CLASS,
                      'gap-2.5 font-medium',
                    )}
                  >
                    <span aria-hidden="true" className="flex text-text-muted">
                      <ProviderLogo provider={provider} title="" />
                    </span>
                    {PROVIDER_LABELS[provider]}
                  </Link>
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Requests</CellLabel>
                  {numbers.exact(totals.requests)}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Errors</CellLabel>
                  {totals.errors > 0 ? (
                    <Link
                      {...link({ provider, status: 'errors' })}
                      className={cx(LINK_CLASS, ROW_LINK_CLASS, 'gap-1')}
                    >
                      {numbers.exact(totals.errors)}{' '}
                      <span
                        className={
                          errorRate(totals) >= 0.05
                            ? 'text-warn-text'
                            : 'text-text-faint'
                        }
                      >
                        ({numbers.share(errorRate(totals))})
                      </span>
                    </Link>
                  ) : (
                    '0'
                  )}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Tokens in</CellLabel>
                  {numbers.exact(totals.input)}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Tokens out</CellLabel>
                  {numbers.exact(totals.output)}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Cache hit</CellLabel>
                  {totals.cacheHit === null ? (
                    <EmptyValue label="No prompt tokens" />
                  ) : (
                    numbers.share(totals.cacheHit)
                  )}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Cost</CellLabel>
                  <span title={exactCost(totals)}>{costText(totals)}</span>
                  {pricingQualifier(totals.pricing) ? (
                    <span className="block text-caption text-text-faint">
                      {pricingQualifier(totals.pricing)}
                    </span>
                  ) : null}
                </TableCell>
              </TableRow>
            ))}
            {unrouted.requests > 0 ? (
              <TableRow className="@max-3xl:grid @max-3xl:h-auto @max-3xl:grid-cols-2 @max-3xl:gap-x-6 @max-3xl:gap-y-3 @max-3xl:py-4 @lg:@max-3xl:grid-cols-3 @2xl:@max-3xl:grid-cols-6">
                <TableCell
                  className={cx(
                    BLOCK_CELL,
                    'text-text-muted @max-3xl:col-span-full',
                  )}
                >
                  Not sent to an upstream
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Requests</CellLabel>
                  {numbers.exact(unrouted.requests)}
                </TableCell>
                <TableCell numeric className={BLOCK_CELL}>
                  <CellLabel>Errors</CellLabel>
                  {numbers.exact(Math.max(0, unrouted.errors))}
                </TableCell>
                <TableCell colSpan={4} className="@max-3xl:hidden" />
              </TableRow>
            ) : null}
          </tbody>
        </Table>
        {idle.length > 0 ? (
          <p className="-mt-3 text-body-sm text-text-faint">
            No requests to{' '}
            {idle.map((provider) => PROVIDER_LABELS[provider]).join(' or ')} in
            the {RANGE_LABEL[range]}.
          </p>
        ) : null}
      </div>
    );
  };

  return (
    <DetailSection
      title="Requests and cost"
      titleAddon={<HelpIcon label="How usage is counted" text={HELP} />}
      description={<span className="@max-lg:hidden">{RANGE_LABEL[range]}</span>}
      action={
        <RangeControl<TimePreset>
          ariaLabel="Usage time range"
          value={range}
          presets={TIME_PRESET_OPTIONS}
          onChange={(next) => {
            if (typeof next === 'string') setRange(next);
          }}
        />
      }
    >
      {body()}
    </DetailSection>
  );
}
