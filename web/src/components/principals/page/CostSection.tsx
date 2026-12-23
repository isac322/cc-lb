import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { isPermissionDenied } from '../../../lib/api';
import { logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { useProviderScope } from '../../../lib/previewControls';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../../lib/pricingCompleteness';
import { PROVIDER_FAMILIES, PROVIDER_LABELS } from '../../../lib/providers';
import { type Principal, useUsage } from '../../../lib/queries';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { PermissionState } from '../../ui/PermissionState';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { Button, cx, Notice, Skeleton } from '../../ui/primitives';
import { CapUse } from './CapUse';
import { type CostShare, CostShares } from './CostShares';
import { RANGE_LABEL, rangeStep } from './model';
import { UsageRangeControl } from './UsageRangeControl';
import { usageTotals } from './usageTotals';
import { useUsageRange } from './useUsageRange';

const HELP =
  'What the same use would cost at API list prices, not what you pay for a subscription. Cache hit is the share of input tokens read from a prompt cache.';

function Figure({
  label,
  value,
  caption,
  tone,
  lead = false,
  'data-testid': testId,
}: {
  label: string;
  value: ReactNode;
  caption?: ReactNode;
  tone?: 'warn' | undefined;
  lead?: boolean;
  'data-testid'?: string;
}) {
  return (
    <div className="min-w-0">
      <dt className="text-body-sm text-text-muted">{label}</dt>
      <dd
        data-testid={testId}
        className={cx(
          'mt-0.5 tabular-nums',
          lead ? 'text-display' : 'text-figure',
          tone === 'warn' ? 'text-warn-text' : 'text-text',
        )}
      >
        {value}
      </dd>
      {caption ? (
        <dd className="text-body-sm text-text-faint tabular-nums">{caption}</dd>
      ) : null}
    </div>
  );
}

/** What this principal costs, on what, and how close that is to its caps. */
export function CostSection({
  principal,
  onEditCaps,
  usedBy,
}: {
  principal: Principal;
  /** Who made the recorded use together: "all keys"; undefined for just one. */
  usedBy: string | undefined;
  onEditCaps?: (() => void) | undefined;
}) {
  const numbers = useNumbers();
  const { scope } = useProviderScope();
  const { range } = useUsageRange();
  const step = rangeStep(range);
  const options = {
    providers: scope === 'all' ? undefined : [scope],
    principalId: principal.id,
  };
  const everything = useUsage(
    range,
    step,
    'none',
    undefined,
    'totals',
    options,
  );
  const byProvider = useUsage(
    range,
    step,
    'provider',
    undefined,
    'totals',
    options,
  );
  const byModel = useUsage(range, step, 'model', undefined, 'totals', options);
  const queries = [everything, byProvider, byModel];
  const caps = principal.default_limits;

  const usage = () => {
    if (queries.some((query) => isPermissionDenied(query.error))) {
      return <PermissionState headingLevel={4} />;
    }
    const retry = () => {
      for (const query of queries) if (query.isError) void query.refetch();
    };
    if (!everything.data || !byProvider.data || !byModel.data) {
      return queries.some((query) => query.isError) ? (
        <Notice
          tone="danger"
          title="Cost could not be loaded"
          action={<Button onClick={retry}>Retry</Button>}
        />
      ) : (
        <div aria-busy="true" className="flex flex-col gap-7">
          <div className="grid grid-cols-2 gap-6 @lg:grid-cols-3">
            {['cost', 'cache', 'errors'].map((figure) => (
              <div key={figure} className="flex flex-col gap-2">
                <Skeleton className="h-3 w-16" />
                <Skeleton className="h-7 w-24" />
              </div>
            ))}
          </div>
          <div className="grid grid-cols-1 gap-x-12 gap-y-7 @2xl:grid-cols-2">
            {['provider', 'model'].map((list) => (
              <div key={list} className="flex flex-col gap-5">
                <Skeleton className="h-3 w-20" />
                <Skeleton className="h-4 w-full" />
                <Skeleton className="h-4 w-full" />
              </div>
            ))}
          </div>
        </div>
      );
    }
    const total = usageTotals(
      everything.data.series.flatMap((series) => series.buckets),
    );
    if (total.requests === 0) {
      return (
        <p className="text-body text-text-muted">
          No requests in the {RANGE_LABEL[range]}.
        </p>
      );
    }
    const providers = new Map(
      byProvider.data.series.map(({ key, buckets }) => [key, buckets]),
    );
    const providerRows = PROVIDER_FAMILIES.flatMap((provider): CostShare[] => {
      const buckets = providers.get(provider);
      return buckets
        ? [
            {
              id: provider,
              name: PROVIDER_LABELS[provider],
              logo: <ProviderLogo provider={provider} title="" />,
              totals: usageTotals(buckets),
            },
          ]
        : [];
    });
    const modelRows = byModel.data.series.map(
      ({ key, buckets }): CostShare => ({
        id: key,
        name: key || 'Unknown model',
        totals: usageTotals(buckets),
      }),
    );
    return (
      <div className="flex flex-col gap-4">
        {queries.some((query) => query.isError) ? (
          <p role="status" className="text-body-sm text-warn-text">
            Could not refresh. These are the last figures read.
          </p>
        ) : null}
        <dl className="grid grid-cols-2 items-end @max-[18rem]:grid-cols-1 gap-x-6 gap-y-5 @lg:grid-cols-3">
          <Figure
            lead
            label={`Total, ${RANGE_LABEL[range]}`}
            data-testid="principal-usage-total-cost"
            value={
              isIndeterminatePricing(total.pricing.pricing_completeness)
                ? '-'
                : numbers.cost(total.cost)
            }
            caption={pricingQualifier(total.pricing) ?? 'at API prices'}
          />
          <Figure
            label="Cache hit"
            value={
              total.cacheHit === null ? '-' : numbers.share(total.cacheHit)
            }
            caption={
              total.cacheHit === null ? 'no input tokens' : 'of input tokens'
            }
          />
          <Figure
            label="Error rate"
            tone={total.errorRate >= 0.05 ? 'warn' : undefined}
            value={numbers.share(total.errorRate)}
            caption={
              <Link
                {...logsLink({
                  principal: principal.id,
                  range,
                  status: total.errors > 0 ? 'errors' : undefined,
                })}
                className="touch-target rounded-xs underline decoration-text-faint underline-offset-4 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              >
                {numbers.exact(total.errors)} of {numbers.exact(total.requests)}{' '}
                requests
              </Link>
            }
          />
        </dl>
        <div className="grid grid-cols-1 items-start gap-x-12 gap-y-4 @2xl:grid-cols-2">
          <CostShares
            title="By provider"
            noun="provider"
            rows={providerRows}
            total={total.cost}
          />
          <CostShares
            title="By model"
            noun="model"
            rows={modelRows}
            total={total.cost}
          />
        </div>
      </div>
    );
  };

  return (
    <DetailSection
      title="Cost"
      titleAddon={<HelpIcon label="How cost is counted" text={HELP} />}
      action={<UsageRangeControl />}
      data-testid="principal-cost"
    >
      {usage()}
      <section
        aria-labelledby={`caps-use-${principal.id}`}
        className="mt-3 flex flex-wrap items-center gap-x-6 gap-y-1 border-t border-border-row pt-2"
      >
        <div>
          <div className="flex items-center gap-1.5">
            <h4
              id={`caps-use-${principal.id}`}
              className="text-body-sm font-medium text-text-muted"
            >
              Use against caps
            </h4>
            {caps.length > 0 ? (
              <HelpIcon
                label="How caps are counted"
                text={
                  usedBy
                    ? `Each proxy key has these caps to itself, and federated sign-ins share one more set. The use shown is everything together (${usedBy}), so each may be further from its cap.`
                    : 'Each proxy key has these caps to itself, and federated sign-ins share one more set.'
                }
              />
            ) : null}
          </div>
          {caps.length > 0 && usedBy ? (
            <p className="text-body-sm text-text-faint">{usedBy}</p>
          ) : null}
        </div>
        {caps.length === 0 ? (
          <p className="flex-1 text-body text-text-muted">None set</p>
        ) : (
          <ul className="grid min-w-0 flex-1 basis-80 grid-cols-1 items-start gap-x-8 gap-y-2 max-md:order-last max-md:basis-full @2xl:grid-cols-2">
            {caps.map((cap, index) => (
              <CapUse
                // biome-ignore lint/suspicious/noArrayIndexKey: caps have no identity of their own.
                key={index}
                cap={cap}
                principalId={principal.id}
              />
            ))}
          </ul>
        )}
        {onEditCaps ? (
          <Button
            variant="ghost"
            className="-mr-3 ml-auto"
            onClick={onEditCaps}
          >
            {caps.length > 0 ? 'Edit caps' : 'Add a cap'}
          </Button>
        ) : null}
      </section>
    </DetailSection>
  );
}
