import { useState } from 'react';

/**
 * While `hold` is true items keep the order they had, so no row moves under the
 * pointer; new ones go last. Otherwise the given order applies.
 */
export function useHeldOrder<T>(
  items: readonly T[],
  idOf: (item: T) => string,
  hold: boolean,
): readonly T[] {
  const ids = items.map(idOf);
  const [order, setOrder] = useState<readonly string[]>(ids);
  const known = new Set(order);
  const next = hold ? [...order, ...ids.filter((id) => !known.has(id))] : ids;
  if (
    next.length !== order.length ||
    next.some((id, index) => id !== order[index])
  ) {
    setOrder(next);
  }
  if (!hold) return items;
  const byId = new Map(items.map((item) => [idOf(item), item]));
  return next.flatMap((id) => byId.get(id) ?? []);
}
