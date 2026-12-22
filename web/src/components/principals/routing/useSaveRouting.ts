import { useMutation, useQueryClient } from '@tanstack/react-query';
import { deleteJson, getJson, postJson, putJson } from '../../../lib/api';
import {
  type ChainSlot,
  invalidatePrincipalRecordQueries,
  type PluginChainEntry,
  PRINCIPAL_WRITE_MUTATION_KEY,
} from '../../../lib/queries';
import {
  byOrder,
  changesOf,
  type RoutingDraft,
  type RoutingSnapshot,
  sameSnapshot,
} from './model';

type Terminal = { strategy: string; revision: number };

async function readChain(id: string, slot: ChainSlot) {
  const { entries } = await getJson<{ entries: PluginChainEntry[] }>(
    `/admin/v1/principals/${id}/plugin-chain?slot=${slot}`,
  );
  return byOrder(entries);
}

const readTerminal = (id: string) =>
  getJson<Terminal>(`/admin/v1/principals/${id}/router-terminal`);

/** Reads what `like` holds again; a chain it could not read stays `null`. */
export async function readRouting(
  id: string,
  like: RoutingSnapshot,
): Promise<RoutingSnapshot> {
  const [router, shape, terminal] = await Promise.all([
    like.router ? readChain(id, 'router') : null,
    like.shape ? readChain(id, 'shape') : null,
    readTerminal(id),
  ]);
  return { router, shape, strategy: terminal.strategy };
}

const insert = (id: string, slot: ChainSlot, pluginId: string) =>
  postJson<PluginChainEntry, { slot: ChainSlot; wasm_registry_id: string }>(
    `/admin/v1/principals/${id}/plugin-chain`,
    { slot, wasm_registry_id: pluginId },
  );

/** Every chain write can bump sibling revisions, so each removal reads first. */
async function remove(id: string, slot: ChainSlot, entryId: string) {
  const entry = (await readChain(id, slot)).find((item) => item.id === entryId);
  if (!entry) return;
  await deleteJson(`/admin/v1/plugin-chain-entries/${entryId}`, {
    ifMatch: entry.revision,
  });
}

/** Adds and orders before removing, so no filter is missing in between. */
async function saveSteps(id: string, draft: RoutingDraft) {
  const wanted: string[] = [];
  for (const step of draft.steps) {
    wanted.push(step.entryId ?? (await insert(id, 'router', step.pluginId)).id);
  }
  const current = await readChain(id, 'router');
  const dropped = current
    .map((entry) => entry.id)
    .filter((entryId) => !wanted.includes(entryId));
  const kept = current
    .map((entry) => entry.id)
    .filter((entryId) => wanted.includes(entryId));
  if (kept.some((entryId, index) => entryId !== wanted[index])) {
    const revisions = new Map(
      current.map((entry) => [entry.id, entry.revision]),
    );
    await postJson(`/admin/v1/principals/${id}/plugin-chain/reorder`, {
      entries: [...wanted, ...dropped].map((entryId, index) => ({
        id: entryId,
        order: (index + 1) * 1000,
        expected_revision: revisions.get(entryId) ?? 0,
      })),
    });
  }
  for (const entryId of dropped) await remove(id, 'router', entryId);
}

/** The slot holds one plugin, so the old one leaves before the new one enters. */
async function saveShape(id: string, pluginId: string | null) {
  for (const entry of await readChain(id, 'shape')) {
    await remove(id, 'shape', entry.id);
  }
  if (pluginId) await insert(id, 'shape', pluginId);
}

/** The saved state is no longer the one the draft started from. */
export class RoutingConflict extends Error {
  readonly latest: RoutingSnapshot;
  constructor(latest: RoutingSnapshot) {
    super('Routing was changed somewhere else');
    this.latest = latest;
  }
}

/**
 * Saves a routing draft as one step for the user. The server has no single
 * write for it, so a failure can leave a part saved: read the state again.
 */
export function useSaveRouting() {
  const client = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    // The drawer shows the error next to the draft.
    meta: { inlineError: true },
    mutationFn: async ({
      id,
      base,
      draft,
    }: {
      id: string;
      base: RoutingSnapshot;
      draft: RoutingDraft;
    }) => {
      const latest = await readRouting(id, base);
      if (!sameSnapshot(base, latest)) throw new RoutingConflict(latest);
      const changes = changesOf(base, draft);
      if (changes.steps) await saveSteps(id, draft);
      if (changes.shape) await saveShape(id, draft.shape);
      if (changes.strategy) {
        const { revision } = await readTerminal(id);
        await putJson<Terminal, { strategy: string }>(
          `/admin/v1/principals/${id}/router-terminal`,
          { strategy: draft.strategy },
          { ifMatch: revision },
        );
      }
    },
    onSettled: (_data, _error, { id }) =>
      Promise.all([
        client.invalidateQueries({ queryKey: ['plugin-chain', id] }),
        invalidatePrincipalRecordQueries(client, id),
      ]),
  });
}
