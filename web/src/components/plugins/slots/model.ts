import type { ChainSlot, PluginEntry } from '../../../lib/queries';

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

export function supportsSlot(plugin: PluginEntry, slot: ChainSlot): boolean {
  return Boolean(plugin.supported_slots?.includes(slot));
}
