import { useNavigate, useSearch } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { TIME_PRESETS, type TimePreset } from '../lib/timePresets';

export type PrincipalSortKey = 'requests' | 'tokens' | 'hit' | 'cost';
/** Highest first, unless it ends in `-asc`. */
export type PrincipalSort = PrincipalSortKey | `${PrincipalSortKey}-asc`;

/** What the address keeps of Overview and a provider's page. */
export interface OverviewSearch {
  /** Part of a principal's name. */
  q?: string;
  /** Order of the principals; absent for the costliest first. */
  sort?: PrincipalSort;
  /** The line about upstreams that need action is open. */
  problems?: 'open';
  /** The request whose detail is open. */
  request?: string;
  range?: TimePreset;
}

const SORTS: readonly unknown[] = [
  'requests',
  'tokens',
  'hit',
  'requests-asc',
  'tokens-asc',
  'hit-asc',
  'cost-asc',
] satisfies PrincipalSort[];

/** The router reads a bare number in the address as a number. */
function text(value: unknown): string | undefined {
  const line = typeof value === 'number' ? String(value) : value;
  return typeof line === 'string' && line ? line : undefined;
}

export function parseOverviewSearch(
  search: Record<string, unknown>,
): OverviewSearch {
  return {
    q: text(search.q),
    request: text(search.request),
    sort: SORTS.includes(search.sort)
      ? (search.sort as PrincipalSort)
      : undefined,
    problems: search.problems === 'open' ? 'open' : undefined,
    range: TIME_PRESETS.find((preset) => preset === search.range),
  };
}

export function sortOf(sort: PrincipalSort | undefined): {
  key: PrincipalSortKey;
  descending: boolean;
} {
  const [key = 'cost', order] = (sort ?? 'cost').split('-');
  return { key: key as PrincipalSortKey, descending: order !== 'asc' };
}

export function sortParam(
  key: PrincipalSortKey,
  descending: boolean,
): PrincipalSort | undefined {
  if (!descending) return `${key}-asc`;
  return key === 'cost' ? undefined : key;
}

/**
 * One value of the address, so that Back and a copied link bring it back. It
 * changes on screen at once and the address follows; changes replace the
 * history entry.
 */
export function useOverviewParam<Key extends keyof OverviewSearch>(
  key: Key,
): [
  value: OverviewSearch[Key],
  setValue: (value: OverviewSearch[Key]) => void,
] {
  const address = (useSearch({ strict: false }) as OverviewSearch)[key];
  const navigate = useNavigate();
  const [value, setValue] = useState(address);
  // Written here and not seen in the address yet.
  const sent = useRef<OverviewSearch[Key][]>([]);
  useEffect(() => {
    const seen = sent.current.lastIndexOf(address);
    if (seen >= 0) {
      sent.current.splice(0, seen + 1);
      return;
    }
    sent.current = [];
    setValue(address);
  }, [address]);
  return [
    value,
    (next) => {
      sent.current.push(next);
      setValue(next);
      void navigate({
        to: '.',
        search: ((previous: Record<string, unknown>) => ({
          ...previous,
          [key]: next,
        })) as never,
        replace: true,
        resetScroll: false,
      });
    },
  ];
}
