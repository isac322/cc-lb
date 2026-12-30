import * as z from 'zod';
import type { Numbers } from '../../../lib/numbers';
import type {
  LimitKind,
  Principal,
  PrincipalDefaultLimit,
} from '../../../lib/queries';
import { TIME_PRESETS, type TimePreset } from '../../../lib/timePresets';

const STATUS_FILTERS = ['all', 'enabled', 'disabled'] as const;
const KIND_FILTERS = ['all', 'human', 'machine', 'admin'] as const;
const POLICY_FILTERS = ['all', 'restricted', 'keepalive', 'compat'] as const;
/** Old links carried status or kind in one `filter` param. */
const LEGACY_FILTERS = [
  'all',
  'enabled',
  'disabled',
  'human',
  'machine',
  'admin',
] as const;
const SORTS = ['name', 'cost', 'active'] as const;
export const PRINCIPAL_VIEWS = ['cost', 'policy', 'keys', 'routing'] as const;

export type StatusFilter = (typeof STATUS_FILTERS)[number];
export type KindFilter = (typeof KIND_FILTERS)[number];
export type PolicyFilter = (typeof POLICY_FILTERS)[number];
export type LegacyFilter = (typeof LEGACY_FILTERS)[number];
export type PrincipalSort = (typeof SORTS)[number];
export type PrincipalView = (typeof PRINCIPAL_VIEWS)[number];

export const principalSearchSchema = z.object({
  selectedId: z.string().optional(),
  /** `issue-key` opens ⌘K on "Issue key for…", so the principal is a choice. */
  action: z.enum(['new', 'issue-key']).optional().catch(undefined),
  /** Opens a dialog of the selected principal once, then leaves the URL. */
  dialog: z.literal('issue-key').optional().catch(undefined),
  /** The open tab; absent or unknown (the old `usage`) means the first one. */
  view: z.enum(PRINCIPAL_VIEWS).optional().catch(undefined),
  q: z.string().default('').catch(''),
  filter: z.enum(LEGACY_FILTERS).default('all').catch('all'),
  status: z.enum(STATUS_FILTERS).default('all').catch('all'),
  kind: z.enum(KIND_FILTERS).default('all').catch('all'),
  policy: z.enum(POLICY_FILTERS).default('all').catch('all'),
  sort: z.enum(SORTS).default('name').catch('name'),
  range: z.enum(TIME_PRESETS).optional().catch(undefined),
});

export const PRINCIPAL_SEARCH_DEFAULTS = {
  q: '',
  filter: 'all',
  status: 'all',
  kind: 'all',
  policy: 'all',
  sort: 'name',
} as const;

export const KIND_LABEL: Record<Principal['kind'], string> = {
  human: 'Person',
  machine: 'Service',
  admin: 'Admin client',
};

export const RANGE_LABEL: Record<TimePreset, string> = {
  '1h': 'last hour',
  '6h': 'last 6 hours',
  '24h': 'last 24 hours',
  '7d': 'last 7 days',
};

export function rangeStep(range: TimePreset): 'hour' | 'minute' {
  return range === '7d' || range === '24h' ? 'hour' : 'minute';
}

/** "1 key", "1,204 keys". */
export function plural(
  numbers: Numbers,
  count: number,
  one: string,
  many = `${one}s`,
): string {
  return `${numbers.exact(count)} ${count === 1 ? one : many}`;
}

/** "a, b and c". */
export function joinWords(items: readonly string[], last = 'and'): string {
  if (items.length < 2) return items[0] ?? '';
  return `${items.slice(0, -1).join(', ')} ${last} ${items[items.length - 1]}`;
}

export function sameList(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false;
  const known = new Set(a);
  return b.every((item) => known.has(item));
}

export function sameCaps(
  a: readonly PrincipalDefaultLimit[],
  b: readonly PrincipalDefaultLimit[],
): boolean {
  return (
    a.length === b.length &&
    a.every((cap, index) => {
      const other = b[index];
      return (
        other !== undefined &&
        cap.kind === other.kind &&
        cap.window_secs === other.window_secs &&
        cap.cap_micros === other.cap_micros
      );
    })
  );
}

const WINDOW_UNITS = [
  [604_800, 'week'],
  [86_400, 'day'],
  [3_600, 'hour'],
  [60, 'minute'],
  [1, 'second'],
] as const;

/** 60 -> "minute", 7200 -> "2 hours". */
export function windowWords(secs: number): string {
  for (const [size, name] of WINDOW_UNITS) {
    if (secs >= size && secs % size === 0) {
      const count = secs / size;
      return count === 1 ? name : `${count} ${name}s`;
    }
  }
  return `${secs} seconds`;
}

const CAP_NOUN: Record<LimitKind, string> = {
  requests: 'requests',
  input_tokens: 'input tokens',
  output_tokens: 'output tokens',
  total_tokens: 'tokens',
  cost_usd: '',
  concurrent: 'requests at once',
};

/** How the server counts: per key, and one shared count for federated sign-ins. */
export const CAP_RULE =
  'Each proxy key counts on its own; federated sign-ins count together.';

/** "120 requests per minute", "$150.00 per day", "16 requests at once". */
export function capSentence(
  cap: PrincipalDefaultLimit,
  numbers: Numbers,
): string {
  const amount =
    cap.kind === 'cost_usd'
      ? `$${(cap.cap_micros / 1e6).toLocaleString(numbers.context.locale, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 6,
        })}`
      : numbers.exact(cap.cap_micros);
  const noun = CAP_NOUN[cap.kind];
  const what = noun ? `${amount} ${noun}` : amount;
  return cap.kind === 'concurrent'
    ? what
    : `${what} per ${windowWords(cap.window_secs)}`;
}

export function isRestricted(principal: Principal): boolean {
  return (
    principal.allowed_models.length > 0 ||
    principal.allowed_upstreams.length > 0 ||
    principal.default_limits.length > 0
  );
}

export function isModelPattern(model: string): boolean {
  return /[*?[\]]/.test(model);
}

/**
 * Whether an allowed-models entry covers a model. The server reads entries with
 * `* ? [ ]` as globs; an entry this cannot translate matches nothing here.
 */
export function modelEntryCovers(entry: string, model: string): boolean {
  if (!isModelPattern(entry)) return entry === model;
  const source = entry
    .replace(/[.+^${}()|\\]/g, '\\$&')
    .replace(/\[!/g, '[^')
    .replace(/\*+/g, '.*')
    .replace(/\?/g, '.');
  try {
    return new RegExp(`^${source}$`).test(model);
  } catch {
    return false;
  }
}
