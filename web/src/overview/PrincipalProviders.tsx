import { Link } from '@tanstack/react-router';
import { useMemo, useRef, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { useElementWidth } from '../components/kit/useElementWidth';
import { OnboardingLink } from '../components/onboarding/OnboardingLink';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  Notice,
  SECTION_LINK_CLASS,
} from '../components/ui/primitives';
import { SearchInput } from '../components/ui/SearchInput';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { TimePreset } from '../lib/timePresets';
import { PrincipalProviderTable } from './PrincipalProviderTable';
import { RANGE_WORDS } from './useOverviewRange';
import { usePrincipalRows } from './usePrincipalRows';

/** Who used which provider: cost and cache hit of every pair, and totals. */
export function PrincipalProviders({
  range: chosenRange,
  providers,
}: {
  range: TimePreset;
  providers: readonly ProviderFamily[];
}) {
  const { rows, range, failed, denied, isError, isPending, known, refetch } =
    usePrincipalRows(chosenRange, providers);
  const [filter, setFilter] = useState('');
  const field = useRef<HTMLInputElement>(null);
  const loaded = useMemo(
    () => providers.filter((provider) => !failed.includes(provider)),
    [providers, failed],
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
      tools={filterable && !narrow ? filterField('w-32 sm:w-56') : undefined}
      action={
        <Link
          to="/principals"
          search={{ sort: 'active' }}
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
        <Notice
          tone="danger"
          title="Could not load principal usage"
          action={<Button onClick={refetch}>Retry</Button>}
        />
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
          <PrincipalProviderTable
            error={false}
            filter={filterable ? filter : ''}
            onClearFilter={() => {
              setFilter('');
              field.current?.focus();
            }}
            loading={isPending}
            providers={loaded}
            rows={rows}
          />
        </>
      )}
    </PageSection>
  );
}
