import type { ReactNode } from 'react';
import type { TimePreset } from '../../../lib/timePresets';
import { EntityFilter, EntityToolbar } from '../../ui/EntityList';
import {
  KIND_LABEL,
  type KindFilter,
  type PolicyFilter,
  type PrincipalSort,
  RANGE_LABEL,
  type StatusFilter,
} from './model';

const POLICY_LABEL: Record<Exclude<PolicyFilter, 'all'>, string> = {
  restricted: 'Restricted or capped',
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
  offCount,
  range,
  action,
  onChange,
}: {
  filters: PrincipalListFilters;
  offCount: number;
  range: TimePreset;
  action: ReactNode;
  onChange: (patch: Partial<PrincipalListFilters>) => void;
}) {
  const { status, kind, policy, sort } = filters;
  const activeFilters = [
    status !== 'all' && {
      label: status === 'enabled' ? 'On' : 'Off',
      onRemove: () => onChange({ status: 'all' }),
    },
    kind !== 'all' && {
      label: KIND_LABEL[kind],
      onRemove: () => onChange({ kind: 'all' }),
    },
    policy !== 'all' && {
      label: POLICY_LABEL[policy],
      onRemove: () => onChange({ policy: 'all' }),
    },
  ].filter((active) => active !== false);
  return (
    <div className="flex flex-col gap-2">
      <EntityToolbar<PrincipalSort>
        entity="principal"
        query={filters.q}
        onSearch={(q) => onChange({ q })}
        activeFilters={activeFilters}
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
            { id: 'restricted', label: POLICY_LABEL.restricted },
            { id: 'keepalive', label: POLICY_LABEL.keepalive },
            { id: 'compat', label: POLICY_LABEL.compat },
          ]}
        />
      </EntityToolbar>
      <p className="text-right text-caption text-text-faint">
        Cost and requests, {RANGE_LABEL[range]}
      </p>
    </div>
  );
}
