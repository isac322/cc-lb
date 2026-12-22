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
    'Uses subscriptions first, and API keys only when no subscription has quota left.',
};

type Summarised = Pick<
  PluginEntry,
  'name' | 'is_builtin' | 'metadata' | 'description' | 'label'
>;

/** The one-line purpose of a plugin, the same wherever it is listed. */
export function pluginSummary(plugin: Summarised | undefined): string {
  if (!plugin) return 'This plugin is no longer in the library.';
  const text =
    (plugin.is_builtin && BUILTIN_SUMMARY[plugin.name]) ||
    plugin.metadata?.purpose ||
    plugin.description ||
    plugin.label;
  if (!text) return 'No description was supplied with this plugin.';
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
