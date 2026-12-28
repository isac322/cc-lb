import {
  capabilitiesOf,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import type {
  PluginChainEntry,
  PluginEntry,
  Principal,
  Upstream,
} from '../../../lib/queries';

const SUBSCRIPTIONS_FIRST = 'subscription-preference';

/** What the built-in preference does for a principal; `hidden`: nothing. */
export type RouterPreference = 'subscription' | 'gemini-cache' | 'hidden';

export const PREFERENCE_TEXT = {
  subscription: {
    action: 'Use subscriptions first',
    phrase: 'subscriptions first',
    help: 'Ranks subscriptions by quota and cache cost, and Gemini API keys and Vertex by likely reuse of a matching prompt prefix. Without it, only the final choice below decides. Explicit cached content stays with its owner.',
  },
  'gemini-cache': {
    action: 'Reuse Gemini cache first',
    phrase: 'Gemini cache reuse first',
    help: 'Favors Gemini API keys and Vertex upstreams likely to reuse a matching prompt prefix. Without it, only the final choice below decides. Explicit cached content stays with its owner.',
  },
} as const;

/**
 * Offered when an upstream in view can use it. The chain runs for every
 * provider, so a subscription outside the chosen provider still names it.
 */
export function routerPreferenceOf(
  principal: Pick<Principal, 'allowed_upstreams'>,
  upstreams: readonly Pick<Upstream, 'id' | 'kind'>[],
  scoped: readonly ProviderFamily[] | undefined,
): RouterPreference {
  let offered = false;
  let hasQuota = false;
  for (const { id, kind } of upstreams) {
    if (
      principal.allowed_upstreams.length > 0 &&
      !principal.allowed_upstreams.includes(id)
    ) {
      continue;
    }
    const provider = providerOf(kind);
    const quota = capabilitiesOf(kind).routingQuota;
    hasQuota ||= quota;
    offered ||=
      (quota || provider === 'gemini') &&
      (scoped === undefined || scoped.includes(provider));
  }
  if (!offered) return 'hidden';
  return hasQuota ? 'subscription' : 'gemini-cache';
}

export const STRATEGY_OPTIONS = [
  {
    value: 'first-pick',
    name: 'First available',
    phrase: 'first available',
  },
  {
    value: 'random',
    name: 'Random',
    phrase: 'a random one',
  },
] as const;

/** What the server holds. A chain is `null` when this user may not read it. */
export interface RoutingSnapshot {
  readonly router: readonly PluginChainEntry[] | null;
  readonly shape: readonly PluginChainEntry[] | null;
  readonly strategy: string;
}

export interface DraftStep {
  /** Stable while the drawer is open. */
  readonly key: string;
  /** The saved entry this step stands for; `null` for a new step. */
  readonly entryId: string | null;
  readonly pluginId: string;
}

export interface RoutingDraft {
  readonly steps: readonly DraftStep[];
  readonly strategy: string;
  readonly shape: string | null;
}

export function byOrder(
  entries: readonly PluginChainEntry[],
): PluginChainEntry[] {
  return [...entries].sort((a, b) => a.order - b.order);
}

const toStep = (entry: PluginChainEntry): DraftStep => ({
  key: entry.id,
  entryId: entry.id,
  pluginId: entry.wasm_registry_id,
});

export function draftOf(snapshot: RoutingSnapshot): RoutingDraft {
  return {
    steps: byOrder(snapshot.router ?? []).map(toStep),
    strategy: snapshot.strategy,
    shape: byOrder(snapshot.shape ?? [])[0]?.wasm_registry_id ?? null,
  };
}

export interface RoutingChanges {
  steps: boolean;
  strategy: boolean;
  shape: boolean;
}

export function changesOf(
  base: RoutingSnapshot,
  draft: RoutingDraft,
): RoutingChanges {
  const saved = draftOf(base);
  return {
    steps:
      saved.steps.length !== draft.steps.length ||
      saved.steps.some((step, i) => step.entryId !== draft.steps[i]?.entryId),
    strategy: saved.strategy !== draft.strategy,
    shape: saved.shape !== draft.shape,
  };
}

/** Whether two reads show the same saved state, revisions included. */
export function sameSnapshot(a: RoutingSnapshot, b: RoutingSnapshot): boolean {
  const mark = ({ router, shape, strategy }: RoutingSnapshot) =>
    JSON.stringify([
      strategy,
      ...[router, shape].map((entries) =>
        byOrder(entries ?? []).map(({ id, revision }) => [id, revision]),
      ),
    ]);
  return mark(a) === mark(b);
}

/** Ties the steps of a draft to the entries that exist now. */
export function rebaseSteps(
  steps: readonly DraftStep[],
  router: readonly PluginChainEntry[],
): DraftStep[] {
  const free = new Map(byOrder(router).map((entry) => [entry.id, entry]));
  for (const step of steps) if (step.entryId) free.delete(step.entryId);
  const existing = new Set(router.map((entry) => entry.id));
  return steps.map((step) => {
    if (step.entryId && existing.has(step.entryId)) return step;
    const twin = [...free.values()].find(
      (entry) => entry.wasm_registry_id === step.pluginId,
    );
    if (twin) free.delete(twin.id);
    return { ...step, entryId: twin?.id ?? null };
  });
}

/** The plugin's own settings, or `null` when it has none. */
export function configText(config: unknown): string | null {
  if (config === null || typeof config !== 'object') return null;
  return Object.keys(config).length > 0 ? JSON.stringify(config) : null;
}

export const isSubscriptionsFirst = (plugin: PluginEntry | undefined) =>
  plugin?.name === SUBSCRIPTIONS_FIRST;

const capitalize = (text: string) => text[0].toUpperCase() + text.slice(1);

/** "Subscriptions first, then 1 filter, then first available". */
export function picksPhrase(
  pluginIds: readonly string[],
  strategy: string,
  plugins: readonly PluginEntry[],
  preference: RouterPreference,
): string {
  const parts: string[] = [];
  let filters = 0;
  const flush = () => {
    if (filters === 0) return;
    parts.push(filters === 1 ? '1 filter' : `${filters} filters`);
    filters = 0;
  };
  for (const id of pluginIds) {
    if (isSubscriptionsFirst(plugins.find((plugin) => plugin.id === id))) {
      flush();
      parts.push(
        PREFERENCE_TEXT[preference === 'hidden' ? 'subscription' : preference]
          .phrase,
      );
    } else {
      filters += 1;
    }
  }
  flush();
  parts.push(
    STRATEGY_OPTIONS.find((option) => option.value === strategy)?.phrase ??
      strategy,
  );
  return capitalize(parts.join(', then '));
}

/** "No", or the plugin that changes requests. */
export function changesPhrase(
  shapeId: string | null,
  plugins: readonly PluginEntry[],
): string {
  if (!shapeId) return 'No';
  const plugin = plugins.find((entry) => entry.id === shapeId);
  return `Yes, with ${plugin?.name ?? shapeId}`;
}
