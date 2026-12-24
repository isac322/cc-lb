import type { ReactNode } from 'react';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type UpstreamAuthFilter,
} from '../../../lib/providers';
import { NEAR_LIMIT_LABEL } from '../../../lib/upstreamState';
import { EntityFilter, EntityToolbar } from '../../ui/EntityList';
import type { FacetCounts } from './listModel';
import type {
  AuthFilter,
  ProviderFilter,
  StatusFilter,
  UpstreamFacets,
  UpstreamSearch,
  UpstreamSort,
} from './search';

const STATUS_LABEL: Record<StatusFilter, string> = {
  all: 'Any status',
  attention: 'Needs action',
  near_limit: NEAR_LIMIT_LABEL,
  disabled: 'Turned off',
};
const AUTH_LABEL: Record<UpstreamAuthFilter, string> = {
  oauth: 'Subscription',
  api_key: 'API key',
  credential: 'Vertex credential',
  wif: 'Workload identity',
};
const SORT_LABEL: Record<UpstreamSort, string> = {
  attention: 'Problems first',
  usage: 'Most used',
  name: 'Name',
};

const counted = (label: string, count = 0) =>
  count > 0 ? `${label} (${count})` : label;

export function UpstreamToolbar({
  query,
  facets,
  sort,
  counts,
  action,
  wide = false,
  onChange,
}: {
  query: string;
  facets: UpstreamFacets;
  sort: UpstreamSort;
  counts: FacetCounts;
  action?: ReactNode;
  /** One row across a full-width page. */
  wide?: boolean;
  onChange: (patch: Partial<UpstreamSearch>) => void;
}) {
  const { status, auth, provider } = facets;
  const providers = PROVIDER_FAMILIES.filter((id) => counts.provider[id]);
  // Any choice here also retires an older link's `filter`.
  const change = (patch: Partial<UpstreamSearch>) =>
    onChange({
      status,
      auth,
      providerFilter: provider,
      ...patch,
      filter: 'all',
    });
  return (
    <EntityToolbar<UpstreamSort>
      entity="upstream"
      wide={wide}
      query={query}
      onSearch={(q) => onChange({ q })}
      action={action}
      activeLabels={[
        ...(status === 'all' ? [] : [STATUS_LABEL[status]]),
        ...(auth === 'all' ? [] : [AUTH_LABEL[auth]]),
        ...(provider === 'all' ? [] : [PROVIDER_LABELS[provider]]),
      ]}
      onClear={() =>
        change({ status: 'all', auth: 'all', providerFilter: 'all' })
      }
      sort={{
        value: sort,
        label: SORT_LABEL[sort],
        options: (Object.keys(SORT_LABEL) as UpstreamSort[]).map((id) => ({
          id,
          label: SORT_LABEL[id],
        })),
        onChange: (next) => onChange({ sort: next }),
      }}
    >
      <EntityFilter<StatusFilter>
        title="Status"
        value={status}
        onChange={(next) => change({ status: next })}
        options={[
          { id: 'all', label: STATUS_LABEL.all },
          {
            id: 'attention',
            label: counted(STATUS_LABEL.attention, counts.action),
          },
          {
            id: 'near_limit',
            label: counted(STATUS_LABEL.near_limit, counts.near),
          },
          { id: 'disabled', label: counted(STATUS_LABEL.disabled, counts.off) },
        ]}
      />
      <EntityFilter<AuthFilter>
        title="Signs in with"
        value={auth}
        onChange={(next) => change({ auth: next })}
        options={[
          { id: 'all', label: 'Anything' },
          ...(Object.keys(AUTH_LABEL) as UpstreamAuthFilter[]).map((id) => ({
            id,
            label: counted(AUTH_LABEL[id], counts.auth[id]),
          })),
        ]}
      />
      {providers.length > 1 ? (
        <EntityFilter<ProviderFilter>
          title="Provider"
          value={provider}
          onChange={(next) => change({ providerFilter: next })}
          options={[
            { id: 'all', label: 'Any provider' },
            ...providers.map((id) => ({
              id,
              label: counted(PROVIDER_LABELS[id], counts.provider[id]),
            })),
          ]}
        />
      ) : null}
    </EntityToolbar>
  );
}
