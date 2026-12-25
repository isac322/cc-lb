import type { ProviderFamily } from '../../../lib/providers';
import type {
  ChainSlot,
  PluginEntry,
  PluginReference,
} from '../../../lib/queries';

/** What each kind of plugin does, in the order a request meets them. */
export const SLOTS: {
  id: ChainSlot;
  /** What a plugin of this kind does. */
  purpose: string;
  /** The protocol word, for technical text. */
  label: string;
  /** One of them, inside a sentence. */
  noun: string;
}[] = [
  {
    id: 'router',
    purpose: 'Chooses an upstream',
    label: 'Router filter',
    noun: 'router filter',
  },
  { id: 'shape', purpose: 'Changes requests', label: 'Shape', noun: 'shape' },
];

/** `router filter` / `shape`; an unknown slot keeps its wire name. */
export function slotName(slot: string | undefined): string {
  return SLOTS.find((entry) => entry.id === slot)?.noun ?? slot ?? 'unknown';
}

/** The built-in filters ship with protocol wording; say what they do. */
const BUILTIN_SUMMARY: Record<string, string> = {
  'subscription-preference':
    'API keys only when no subscription has quota left. Gemini keys by likely cache reuse.',
};

type Summarised = Pick<
  PluginEntry,
  'name' | 'is_builtin' | 'metadata' | 'description' | 'label'
>;

/**
 * The one-line purpose of a plugin, the same wherever it is listed; empty when
 * the plugin has none.
 */
export function pluginSummary(plugin: Summarised | undefined): string {
  if (!plugin) return 'Its details are not available.';
  const text =
    (plugin.is_builtin && BUILTIN_SUMMARY[plugin.name]) ||
    plugin.metadata?.purpose ||
    plugin.description ||
    plugin.label;
  if (!text) return '';
  return /[.!?]$/.test(text) ? text : `${text}.`;
}

/**
 * Who uses a plugin: "15 principals and the defaults". A principal that runs
 * it in two places counts once.
 */
export function usesSummary(references: readonly PluginReference[]): string {
  const principals = new Set<string | undefined>();
  const upstreams = new Set<string | undefined>();
  let defaults = false;
  for (const reference of references) {
    if (reference.kind === 'plugin_chain') {
      principals.add(reference.principal_id);
    } else if (reference.kind === 'upstream_warmup_dialect') {
      upstreams.add(reference.upstream_id);
    } else {
      defaults = true;
    }
  }
  const count = (size: number, noun: string) =>
    size > 0 ? [`${size} ${noun}${size === 1 ? '' : 's'}`] : [];
  const parts = [
    ...count(principals.size, 'principal'),
    ...(defaults ? ['the defaults'] : []),
    ...count(upstreams.size, 'upstream'),
  ];
  return parts.length > 1
    ? `${parts.slice(0, -1).join(', ')} and ${parts.at(-1)}`
    : (parts[0] ?? 'nothing');
}

export function supportsSlot(plugin: PluginEntry, slot: ChainSlot): boolean {
  return Boolean(plugin.supported_slots?.includes(slot));
}

/** Whether it can change the warm-up requests of this provider's upstreams. */
export function supportsWarmup(
  plugin: PluginEntry,
  provider: ProviderFamily,
): boolean {
  return (
    supportsSlot(plugin, 'shape') && `shape_${provider}` in plugin.hook_metadata
  );
}

/** Part of cc-lb itself: it has no file, so its size and hash mean nothing. */
export function isShipped(plugin: PluginEntry): boolean {
  return Boolean(plugin.is_builtin) && plugin.size_bytes === 0;
}

const REFERENCE_ORDER: PluginReference['kind'][] = [
  'default_principal_plugin_chain',
  'plugin_chain',
  'upstream_warmup_dialect',
];

/** The defaults first, then principals and upstreams by name. */
export function sortReferences(
  references: readonly PluginReference[],
): PluginReference[] {
  const name = (reference: PluginReference) =>
    reference.principal_name ??
    reference.upstream_name ??
    reference.principal_id ??
    reference.upstream_id ??
    '';
  return [...references].sort(
    (a, b) =>
      REFERENCE_ORDER.indexOf(a.kind) - REFERENCE_ORDER.indexOf(b.kind) ||
      name(a).localeCompare(name(b), undefined, { numeric: true }),
  );
}
