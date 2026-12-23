import type { ReactNode } from 'react';
import type { TimePreset } from '../../../lib/timePresets';
import { EntityFilter, EntityToolbar } from '../../ui/EntityList';
import {
  KIND_LABEL,
  type KindFilter,
  type PolicyFilter,
  type PrincipalSort,
  plural,
  RANGE_LABEL,
  type StatusFilter,
} from './model';

const POLICY_LABEL: Record<Exclude<PolicyFilter, 'all'>, string> = {
  restricted: 'Restricted',
  keepalive: 'Keepalive on',
  compat: 'OpenAI overrides',
};

const SORT_LABEL: Record<PrincipalSort, string> = {
  name: 'Name',
  cost: 'Highest cost',
  active: 'Most requests',
};

export interface PrincipalListFilters {
  q: string;
  status: StatusFilter;
  kind: KindFilter;
  policy: PolicyFilter;
  sort: PrincipalSort;
}

/** Search, filter and sort, then the header of the list's figure column. */
export function PrincipalToolbar({
  filters,
  total,
  offCount,
  range,
  action,
  onChange,
}: {
  filters: PrincipalListFilters;
  total: number;
  offCount: number;
  range: TimePreset;
  action: ReactNode;
  onChange: (patch: Partial<PrincipalListFilters>) => void;
}) {
  const { status, kind, policy, sort } = filters;
  const activeLabels = [
    status === 'all' ? null : status === 'enabled' ? 'On' : 'Off',
    kind === 'all' ? null : KIND_LABEL[kind],
    policy === 'all' ? null : POLICY_LABEL[policy],
  ].filter((label) => label !== null);

  return (
    <div className="flex flex-col gap-2">
      <p className="pb-1 text-body-sm text-text-muted md:px-3">
        People and services that send requests.
      </p>
      <EntityToolbar<PrincipalSort>
        entity="principal"
        query={filters.q}
        onSearch={(q) => onChange({ q })}
        activeLabels={activeLabels}
        onClear={() => onChange({ status: 'all', kind: 'all', policy: 'all' })}
        action={action}
        sort={{
          value: sort,
          label: SORT_LABEL[sort],
          options: [
            { id: 'name', label: SORT_LABEL.name },
            { id: 'cost', label: SORT_LABEL.cost },
            { id: 'active', label: SORT_LABEL.active },
          ],
          onChange: (next) => onChange({ sort: next }),
        }}
      >
        <EntityFilter<StatusFilter>
          title="Status"
          value={status}
          onChange={(next) => onChange({ status: next })}
          options={[
            { id: 'all', label: 'On or off' },
            { id: 'enabled', label: 'On' },
            {
              id: 'disabled',
              label: offCount > 0 ? `Off (${offCount})` : 'Off',
            },
          ]}
        />
        <EntityFilter<KindFilter>
          title="Kind"
          value={kind}
          onChange={(next) => onChange({ kind: next })}
          options={[
            { id: 'all', label: 'Any kind' },
            { id: 'human', label: KIND_LABEL.human },
            { id: 'machine', label: KIND_LABEL.machine },
            { id: 'admin', label: KIND_LABEL.admin },
          ]}
        />
        <EntityFilter<PolicyFilter>
          title="Policy"
          value={policy}
          onChange={(next) => onChange({ policy: next })}
          options={[
            { id: 'all', label: 'Any policy' },
            { id: 'restricted', label: 'Has a restriction or cap' },
            { id: 'keepalive', label: 'Cache keepalive on' },
            { id: 'compat', label: 'OpenAI compatibility overrides' },
          ]}
        />
      </EntityToolbar>
      <div className="flex items-baseline justify-between gap-3 text-caption text-text-faint md:px-3">
        <span>
          {plural(total, 'principal')}
          {offCount > 0 ? `, ${offCount} off` : null}
        </span>
        <span>Cost and requests, {RANGE_LABEL[range]}</span>
      </div>
    </div>
  );
}
