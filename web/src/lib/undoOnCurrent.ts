import type { QueryClient, QueryKey } from '@tanstack/react-query';
import { ApiError } from './api';

/**
 * Writes an Undo on top of the record as it is now, so an edit of another
 * setting since then neither refuses it nor is lost. `write` changes only the
 * setting being undone. A write that lands in between is read and tried again
 * once. Rejects when the Undo failed; the caller reports it, also after its
 * component has left the screen.
 */
export async function undoOnCurrent<List, Item>({
  client,
  queryKey,
  find,
  saved,
  write,
}: {
  client: QueryClient;
  /** The list that holds the record. */
  queryKey: QueryKey;
  find: (list: List) => Item | undefined;
  /** What the write to undo returned; used when the list cannot be read. */
  saved: Item;
  write: (now: Item) => Promise<unknown>;
}): Promise<void> {
  const attempt = async () => {
    await client.refetchQueries({ queryKey, exact: true });
    const list = client.getQueryData<List>(queryKey);
    await write((list && find(list)) ?? saved);
  };
  try {
    await attempt();
  } catch (error) {
    const moved =
      error instanceof ApiError &&
      (error.status === 409 || error.status === 412);
    if (!moved) throw error;
    await attempt();
  }
}
