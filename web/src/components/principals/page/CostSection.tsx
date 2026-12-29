import { Link } from '@tanstack/react-router';
import { type ReactNode, useState } from 'react';
import {
  type DashboardUsageResponse,
  isPermissionDenied,
} from '../../../lib/api';
import { isAwaited } from '../../../lib/isAwaited';
import { logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { useProviderScope } from '../../../lib/previewControls';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../../lib/pricingCompleteness';
import { PROVIDER_FAMILIES, PROVIDER_LABELS } from '../../../lib/providers';
import { type Principal, useUsage } from '../../../lib/queries';
import type { TimePreset } from '../../../lib/timePresets';
import { usageTotals } from '../../../lib/usageTotals';
import { Settled } from '../../kit/Settled';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { Button, cx, SECTION_LINK_CLASS, Skeleton } from '../../ui/primitives';
import { CapUse } from './CapUse';
import { type CostRow, CostTable } from './CostTable';
import { plural, RANGE_LABEL, rangeStep } from './model';
import { UsageRangeControl } from './UsageRangeControl';
import { useUsageRange } from './useUsageRange';

function Figure({
  label,
  help,
  value,
  exact,
  caption,
  tone,
  lead = false,
  'data-testid': testId,
}: {
  label: string;
  help?: string;
  value: ReactNode;
  exact?: string;
  caption?: ReactNode;
  tone?: 'warn' | undefined;
  lead?: boolean;
  'data-testid'?: string;
}) {
  return (
    <div className="min-w-0">
      <dt className="flex items-center gap-1 text-body-sm text-text-muted">
        {label}
        {help ? <HelpIcon label={`${label} info`} text={help} /> : null}
      </dt>
      <dd
        data-testid={testId}
        title={exact === value ? undefined : exact}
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
  usedByKnown,
  children,
}: {
  principal: Principal;
  /** Whose use is summed: "all keys together"; undefined for just one. */
  usedBy: string | undefined;
  /** Whether that is known. */
  usedByKnown: boolean;
  /** The sections below, which wait for the length of this one. */
  children: ReactNode;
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
  // The three reads belong together: while a new range loads, the last
  // complete set stays, with the range it was read for.
  const [held, setHeld] = useState<{
    range: TimePreset;
    data: readonly DashboardUsageResponse[];
  } | null>(null);
  if (
    everything.data &&
    byProvider.data &&
    byModel.data &&
    !queries.some((query) => query.isPlaceholderData) &&
    (held?.range !== range ||
      held.data[0] !== everything.data ||
      held.data[1] !== byProvider.data ||
      held.data[2] !== byModel.data)
  ) {
    setHeld({ range, data: [everything.data, byProvider.data, byModel.data] });
  }
  const caps = principal.default_limits;

  const usage = () => {
    if (queries.some((query) => isPermissionDenied(query.error))) {
      return <PermissionState headingLevel={4} />;
    }
    const failed = queries.find((query) => query.isError);
    const retry = () => {
      for (const query of queries) if (query.isError) void query.refetch();
    };
    if (!held || !everything.data || !byProvider.data || !byModel.data) {
      return failed ? (
        <LoadFailure what="cost" error={failed.error} onRetry={retry} />
      ) : (
        <div aria-busy="true" className="flex flex-col gap-7">
          <div className="grid grid-cols-2 gap-6 @lg:grid-cols-3 @2xl:grid-cols-5">
            {['cost', 'requests', 'tokens', 'cache', 'errors'].map((figure) => (
              <div key={figure} className="flex flex-col gap-2">
                <Skeleton className="h-3 w-16" />
                <Skeleton className="h-7 w-24" />
              </div>
            ))}
          </div>
          <div className="flex flex-col gap-4">
            {['w-20', 'w-28', 'w-24', 'w-32'].map((width) => (
              <div key={width} className="flex justify-between gap-6">
                <Skeleton className={cx('h-4', width)} />
                <Skeleton className="h-4 w-2/3" />
              </div>
            ))}
          </div>
        </div>
      );
    }
    const shownRange = held.range;
    const [allUse, providerUse, modelUse] = held.data as [
      DashboardUsageResponse,
      DashboardUsageResponse,
      DashboardUsageResponse,
    ];
    const total = usageTotals(
      allUse.series.flatMap((series) => series.buckets),
    );
    if (total.requests === 0) {
      return (
        <p className="text-body text-text-muted">
          No requests in the {RANGE_LABEL[shownRange]}.
        </p>
      );
    }
    const providers = new Map(
      providerUse.series.map(({ key, buckets }) => [key, buckets]),
    );
    const providerRows = PROVIDER_FAMILIES.flatMap((provider): CostRow[] => {
      const buckets = providers.get(provider);
      return buckets
        ? [
            {
              id: provider,
              filter: { provider },
              name: PROVIDER_LABELS[provider],
              logo: <ProviderLogo provider={provider} title="" />,
              totals: usageTotals(buckets),
            },
          ]
        : [];
    });
    // Requests refused before an upstream was chosen belong to no provider.
    const routed = usageTotals([...providers.values()].flat());
    const modelRows = modelUse.series.map(
      ({ key, buckets }): CostRow => ({
        id: key,
        name: key || 'Unknown model',
        mono: key !== '',
        ...(key ? { filter: { model: key } } : {}),
        totals: usageTotals(buckets),
      }),
    );
    return (
      <div className="flex flex-col gap-4">
        {failed ? (
          <LoadFailure stale what="cost" error={failed.error} onRetry={retry} />
        ) : null}
        <dl className="grid grid-cols-2 items-start gap-x-6 gap-y-5 @max-[18rem]:grid-cols-1 @lg:grid-cols-3 @2xl:grid-cols-5">
          <Figure
            lead
            label="Cost at list price"
            data-testid="principal-usage-total-cost"
            value={
              isIndeterminatePricing(total.pricing.pricing_completeness)
                ? '-'
                : numbers.cost(total.cost)
            }
            caption={pricingQualifier(total.pricing)}
          />
          <Figure
            label="Requests"
            value={numbers.compact(total.requests)}
            exact={numbers.exact(total.requests)}
            caption={
              <Link
                {...logsLink({ principal: principal.id, range: shownRange })}
                className={SECTION_LINK_CLASS}
              >
                Open in Logs
              </Link>
            }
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
          />
          <Figure
            label="Cache hit"
            value={
              total.cacheHit === null ? '-' : numbers.share(total.cacheHit)
            }
          />
          <Figure
            label="Error rate"
            help="With 401, 403, 404 and requests cc-lb refused, as in Logs. Provider pages leave those out."
            tone={total.errorRate >= 0.05 ? 'warn' : undefined}
            value={numbers.share(total.errorRate)}
            caption={
              total.errors > 0 ? (
                <Link
                  {...logsLink({
                    principal: principal.id,
                    range: shownRange,
                    status: 'errors',
                  })}
                  className={SECTION_LINK_CLASS}
                >
                  {plural(numbers, total.errors, 'error')}
                </Link>
              ) : (
                'no errors'
              )
            }
          />
        </dl>
        <CostTable
          groups={[
            { title: 'Provider', noun: 'provider', rows: providerRows },
            { title: 'Model', noun: 'model', rows: modelRows },
          ]}
          total={total.cost}
          unrouted={{
            requests: total.requests - routed.requests,
            errors: Math.max(0, total.errors - routed.errors),
          }}
          linkFor={(filter, status) =>
            logsLink({
              principal: principal.id,
              range: shownRange,
              ...filter,
              status,
            })
          }
        />
      </div>
    );
  };

  const settled = !queries.some(isAwaited);
  return (
    <>
      <DetailSection
        title="Cost"
        action={<UsageRangeControl />}
        data-testid="principal-cost"
      >
        {usage()}
        <Settled when={settled && usedByKnown} className="">
          <section
            aria-labelledby={`caps-use-${principal.id}`}
            className="mt-2 flex flex-wrap items-center gap-x-6 gap-y-1"
          >
            <div>
              <h4
                id={`caps-use-${principal.id}`}
                className="text-body-sm font-medium text-text-muted"
              >
                Use against caps
              </h4>
              {caps.length > 0 && usedBy ? (
                <p className="text-body-sm text-text-faint">{usedBy}</p>
              ) : null}
            </div>
            {caps.length === 0 ? (
              <p className="flex-1 text-body text-text-muted">None set</p>
            ) : (
              <ul className="grid min-w-0 flex-1 basis-80 grid-cols-1 items-start gap-x-8 gap-y-2 max-md:order-last max-md:basis-full @2xl:grid-cols-2">
                {caps.map((cap, index) => (
                  <CapUse key={index} cap={cap} principalId={principal.id} />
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
        </Settled>
      </DetailSection>
      <Settled when={settled && usedByKnown} className="gap-10">
        {children}
      </Settled>
    </>
  );
}
