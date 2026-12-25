import { useRouter } from '@tanstack/react-router';
import {
  type Dispatch,
  type SetStateAction,
  useLayoutEffect,
  useState,
} from 'react';

const MAX_ENTRIES = 50;
const kept = new Map<string, unknown>();

/**
 * State that Back and Forward find again after leaving the page: it is kept
 * per history entry, in this tab only. A new visit starts with `initial`.
 * `recall` reads what the current entry had, for a step inside the page.
 */
export function useEntryState<T>(
  name: string,
  initial: () => T,
): [T, Dispatch<SetStateAction<T>>, recall: () => T | undefined] {
  const router = useRouter({ warn: false });
  const entry = router?.history.location.state.__TSR_key;
  const key = entry && `${name}:${entry}`;
  const recall = () => (key ? (kept.get(key) as T | undefined) : undefined);
  const [value, setValue] = useState<T>(() => recall() ?? initial());
  // Opening a detail or a filter makes another entry of the same visit.
  useLayoutEffect(() => {
    if (!key) return;
    kept.delete(key);
    kept.set(key, value);
    if (kept.size > MAX_ENTRIES) {
      kept.delete(kept.keys().next().value as string);
    }
  }, [key, value]);
  return [value, setValue, recall];
}
