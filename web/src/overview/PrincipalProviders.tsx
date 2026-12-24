import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { useMemo, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { OnboardingLink } from '../components/onboarding/OnboardingLink';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  INPUT_SM_CLASS,
  Notice,
  SECTION_LINK_CLASS,
} from '../components/ui/primitives';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { TimePreset } from '../lib/timePresets';
import { PrincipalProviderTable } from './PrincipalProviderTable';
import { RANGE_WORDS } from './useOverviewRange';
import { usePrincipalRows } from './usePrincipalRows';

/** Who used which provider: cost and cache hit of every pair, and totals. */
export function PrincipalProviders({
  range,
  providers,
}: {
  range: TimePreset;
  providers: readonly ProviderFamily[];
}) {
  const { rows, failed, denied, isError, isPending, known, refetch } =
    usePrincipalRows(range, providers);
  const [filter, setFilter] = useState('');
  const loaded = useMemo(
    () => providers.filter((provider) => !failed.includes(provider)),
    [providers, failed],
  );
  return (
    <PageSection
      title="Principal usage"
      subtitle={`${RANGE_WORDS[range].replace('last', 'Last')}, cost at list price / cache hit`}
      action={
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          {rows.length > 8 ? (
            <Input
              aria-label="Filter principals by name"
              type="search"
              placeholder="Filter by name"
              className={cx(INPUT_SM_CLASS, 'w-40! sm:w-56!')}
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
            />
          ) : null}
          <Link
            to="/principals"
            search={{ sort: 'active' }}
            className={SECTION_LINK_CLASS}
          >
            View all<span className="max-sm:sr-only"> principals</span>
          </Link>
        </div>
      }
    >
      {denied ? (
        <PermissionState headingLevel={3} />
      ) : isError ? (
        <Notice
          tone="danger"
          title="Principal usage could not be loaded"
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
              title={`${failed.map((provider) => PROVIDER_LABELS[provider]).join(', ')} could not be loaded`}
              action={<Button onClick={refetch}>Retry</Button>}
            >
              The totals leave it out.
            </Notice>
          ) : null}
          <PrincipalProviderTable
            error={false}
            filter={rows.length > 8 ? filter : ''}
            loading={isPending}
            providers={loaded}
            rows={rows}
          />
        </>
      )}
    </PageSection>
  );
}
