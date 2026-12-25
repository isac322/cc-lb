import { Link } from '@tanstack/react-router';
import { useMemo, useRef, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { useElementWidth } from '../components/kit/useElementWidth';
import { OnboardingLink } from '../components/onboarding/OnboardingLink';
import { LoadFailure } from '../components/ui/LoadFailure';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  Notice,
  SECTION_LINK_CLASS,
} from '../components/ui/primitives';
import { SearchInput } from '../components/ui/SearchInput';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { TimePreset } from '../lib/timePresets';
import { sortOf, sortParam, useOverviewParam } from './overviewSearch';
import { PrincipalProviderTable } from './PrincipalProviderTable';
import { RANGE_WORDS } from './useOverviewRange';
import { usePrincipalRows } from './usePrincipalRows';

const FILTER_WIDTH = 'w-36 sm:w-56';

/** Who used which provider: cost and cache hit of every pair, and totals. */
export function PrincipalProviders({
  range: chosenRange,
  providers,
  listed,
}: {
  range: TimePreset;
  providers: readonly ProviderFamily[];
  /** False while it is not known which of them are set up. */
  listed: boolean;
}) {
  const {
    rows,
    range,
    failed,
    denied,
    isError,
    isPending,
    known,
    error,
    refetch,
  } = usePrincipalRows(chosenRange, providers);
  const [filter = '', setFilterParam] = useOverviewParam('q');
  const [sort, setSort] = useOverviewParam('sort');
  const { key: sortKey, descending } = sortOf(sort);
  // The order of a provider's page can name a figure that has no column here.
  const ascending = sortKey === 'cost' && !descending;
  const box = useRef<HTMLDivElement>(null);
  // The height of the full list, held while it is filtered: a shorter page
  // would scroll the field away from under the reader.
  const [height, setHeight] = useState<number>();
  const setFilter = (next: string) => {
    if (!filter && box.current) setHeight(box.current.offsetHeight);
    setFilterParam(next || undefined);
  };
  const field = useRef<HTMLInputElement>(null);
  const loaded = useMemo(
    () =>
      providers.filter(
        (provider) =>
          !failed.includes(provider) &&
          (listed || rows.some((row) => row.providers[provider])),
      ),
    [providers, failed, listed, rows],
  );
  const filterable = rows.length > 8;
  // Large text on a phone: beside the field the range would break every word.
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const narrow = frameWidth > 0 && frameWidth / scale < 300;
  const filterField = (className: string) => (
    <SearchInput
      ref={field}
      aria-label="Filter principals by name"
      placeholder="Filter by name"
      className={className}
      value={filter}
      onValueChange={setFilter}
    />
  );
  return (
    <PageSection
      title="Principal usage"
      subtitle={
        <>
          {`${RANGE_WORDS[range].replace('last', 'Last')}, `}
          <span className="max-sm:hidden">cost at </span>list price / cache hit
        </>
      }
      tools={
        narrow ? undefined : filterable ? (
          filterField(FILTER_WIDTH)
        ) : (
          // Its room: the heading must not move when a long list arrives.
          <div className={cx(FILTER_WIDTH, 'h-8 max-lg:h-11')} />
        )
      }
      action={
        <Link
          to="/principals"
          search={{ sort: 'cost' }}
          className={SECTION_LINK_CLASS}
        >
          View all<span className="max-sm:sr-only"> principals</span>
        </Link>
      }
    >
      <div ref={frameRef} className="-mb-3" />
      {filterable && narrow ? filterField('w-full') : null}
      {denied ? (
        <PermissionState headingLevel={3} />
      ) : isError ? (
        <LoadFailure what="principal usage" error={error} onRetry={refetch} />
      ) : !isPending && known === 0 ? (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-body text-text-muted">
          <p>Nobody can send requests yet.</p>
          <OnboardingLink target="new-principal">Add principal</OnboardingLink>
        </div>
      ) : !isPending && rows.length === 0 && failed.length === 0 ? (
        <p className="text-body text-text-muted">
          {`No requests in the ${RANGE_WORDS[range]}.`}
        </p>
      ) : (
        <>
          {failed.length > 0 ? (
            <Notice
              tone="warning"
              title={`Could not load ${failed.map((provider) => PROVIDER_LABELS[provider]).join(', ')}`}
              action={<Button onClick={refetch}>Retry</Button>}
            >
              The totals leave it out.
            </Notice>
          ) : null}
          <div ref={box} style={filter ? { minHeight: height } : undefined}>
            <PrincipalProviderTable
              ascending={ascending}
              onSort={() => setSort(sortParam('cost', ascending))}
              filter={filterable ? filter : ''}
              onClearFilter={() => {
                setFilter('');
                field.current?.focus();
              }}
              loading={isPending}
              providers={loaded}
              rows={rows}
            />
          </div>
        </>
      )}
    </PageSection>
  );
}
