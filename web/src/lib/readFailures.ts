import type { Query } from '@tanstack/react-query';
import { toast } from 'sonner';
import { ApiError } from './api';

/**
 * Where a section of the page itself says that the read failed: everywhere it
 * is used, or on the addresses (path and search) that match.
 */
type Inline = 'everywhere' | RegExp | readonly RegExp[];

const OVERVIEW = /^\/(?:$|\?|providers\/)/;
const OVERVIEW_OR_UPSTREAMS = /^\/(?:$|\?|providers\/|upstreams)/;
/** The Usage tab is the default, so it is every address but Connection's. */
const UPSTREAM_USAGE = /^\/upstreams(?!.*[?&]view=setup)/;
const PRINCIPAL_USAGE = /^\/principals/;
const PRINCIPAL_KEYS = /^\/principals.*[?&]view=keys/;
const PRINCIPAL_ROUTING = /^\/principals.*[?&]view=routing/;

interface Read {
  /** Start of the query key; the longest match wins. */
  key: readonly string[];
  what: string;
  inline?: Inline;
  /** Where the page also says that a refresh failed and the data is old. */
  inlineStale?: Inline;
  /** Servers without the feature answer 400 or 404, which is no failure. */
  optional?: boolean;
}

/**
 * What each read is called. A query can also name itself with `meta.what`, and
 * one whose every consumer shows the failure sets `meta.inlineError`.
 */
const READS: readonly Read[] = [
  // The top bar says "Server offline".
  {
    key: ['health'],
    what: 'server health',
    inline: 'everywhere',
    inlineStale: 'everywhere',
  },
  { key: ['status'], what: 'upstream status' },
  { key: ['summary'], what: 'traffic totals', inline: OVERVIEW },
  {
    key: ['usage'],
    what: 'usage',
    inline: [OVERVIEW, UPSTREAM_USAGE, PRINCIPAL_USAGE],
    inlineStale: PRINCIPAL_USAGE,
  },
  {
    key: ['principal-totals-by-provider'],
    what: 'usage by principal',
    inline: OVERVIEW,
  },
  {
    key: ['upstreams'],
    what: 'upstreams',
    inline: [OVERVIEW_OR_UPSTREAMS, PRINCIPAL_USAGE],
    inlineStale: OVERVIEW_OR_UPSTREAMS,
  },
  { key: ['principals'], what: 'principals', inline: /^\/principals/ },
  { key: ['principal-keys'], what: 'proxy keys', inline: PRINCIPAL_KEYS },
  {
    key: ['router-terminal'],
    what: 'the routing policy',
    inline: PRINCIPAL_ROUTING,
  },
  {
    key: ['plugin-chain'],
    what: 'the routing policy',
    inline: PRINCIPAL_ROUTING,
  },
  {
    key: ['plugins'],
    what: 'plugins',
    inline: /^\/plugins/,
    inlineStale: /^\/plugins/,
  },
  {
    key: ['default-plugin-chain'],
    what: 'the default plugin steps',
    inline: /^\/plugins.*[?&]tab=defaults/,
  },
  { key: ['plugin-references'], what: 'where plugins are used' },
  {
    key: ['events'],
    what: 'requests',
    inline: [OVERVIEW_OR_UPSTREAMS, /^\/logs/],
  },
  {
    key: ['events', 'histogram'],
    what: 'the request chart',
    inline: /^\/logs/,
  },
  {
    key: ['upstream-oauth-status'],
    what: 'the sign-in status',
    inline: /^\/upstreams.*[?&]view=setup/,
    inlineStale: /^\/upstreams.*[?&]view=setup/,
  },
  {
    key: ['config'],
    what: 'settings',
    inline: /^\/settings/,
    inlineStale: /^\/settings/,
  },
  {
    key: ['subscription-quota', 'latest'],
    what: 'limit readings',
    inline: [OVERVIEW, UPSTREAM_USAGE],
    inlineStale: [OVERVIEW, UPSTREAM_USAGE],
  },
  {
    key: ['subscription-quota', 'series'],
    what: 'limit history',
    inline: [OVERVIEW, UPSTREAM_USAGE],
  },
  {
    key: ['subscription-quota', 'pool-history'],
    what: 'pool history',
    inline: OVERVIEW,
  },
  {
    key: ['subscription-quota', 'credit-history'],
    what: 'credit history',
    inline: OVERVIEW,
    inlineStale: OVERVIEW,
  },
  { key: ['limit-resets'], what: 'limit resets', optional: true },
  {
    key: ['cache-keepalive'],
    what: 'keepalive results',
    inline: 'everywhere',
    inlineStale: 'everywhere',
  },
  {
    key: ['warmup'],
    what: 'warm-up results',
    inline: 'everywhere',
    inlineStale: 'everywhere',
  },
  {
    key: ['federation'],
    what: 'federation',
    inline: [/^\/federation/, PRINCIPAL_KEYS],
  },
];

type AnyQuery = Query<unknown, unknown, unknown>;

function readOf(query: AnyQuery): Read | undefined {
  let best: Read | undefined;
  for (const read of READS) {
    if (
      read.key.every((part, index) => query.queryKey[index] === part) &&
      read.key.length > (best?.key.length ?? 0)
    ) {
      best = read;
    }
  }
  return best;
}

function nameOf(query: AnyQuery, read: Read | undefined): string {
  const named = query.meta?.what;
  return typeof named === 'string'
    ? named
    : (read?.what ?? 'part of this page');
}

function covers(inline: Inline | undefined): boolean {
  if (inline === undefined) return false;
  if (inline === 'everywhere') return true;
  const address = window.location.pathname + window.location.search;
  return [inline].flat().some((pattern) => pattern.test(address));
}

/**
 * A page has room for the failure where the data would be. Once it shows data,
 * a failed refresh is silent there unless the page says so (`inlineStale`).
 */
function shownInPage(read: Read, query: AnyQuery): boolean {
  return covers(
    query.state.data === undefined ? read.inline : read.inlineStale,
  );
}

const TOAST_ID = 'read-failures';
/** Reads that failed and have not worked since. Each is told once. */
const failed = new Map<string, Set<AnyQuery>>();

function list(names: readonly string[]): string {
  if (names.length > 3) {
    return `${names.slice(0, 2).join(', ')} and ${names.length - 2} more`;
  }
  return names.length > 1
    ? `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`
    : (names[0] ?? '');
}

function retry() {
  const queries = [...failed.values()].flatMap((set) => [...set]);
  stopWatching();
  // Told again if it still fails.
  failed.clear();
  for (const query of queries) void query.fetch().catch(() => undefined);
}

/** The corner a notification takes, at the bottom right. */
const TOAST_WIDTH = 380;
const TOAST_HEIGHT = 140;
/** Below `lg` the phone bar lifts it into the reach of any dialog. */
const LG_WIDTH = 1024;

/** An open dialog stands where the notification would be. */
function dialogInTheWay(): boolean {
  return [...document.querySelectorAll('[aria-modal="true"]')].some(
    (dialog) => {
      const { right, bottom } = dialog.getBoundingClientRect();
      return (
        window.innerWidth < LG_WIDTH ||
        (right > window.innerWidth - TOAST_WIDTH &&
          bottom > window.innerHeight - TOAST_HEIGHT)
      );
    },
  );
}

let watching: MutationObserver | undefined;

/** Runs `then` as soon as a dialog is, or is no longer, in the way. */
function whenDialog(inTheWay: boolean, then: () => void) {
  stopWatching();
  if (dialogInTheWay() === inTheWay) return then();
  watching = new MutationObserver(() => {
    if (dialogInTheWay() !== inTheWay) return;
    stopWatching();
    then();
  });
  watching.observe(document.body, { childList: true, subtree: true });
}

function stopWatching() {
  watching?.disconnect();
  watching = undefined;
}

/** A notification never lies over an open dialog and its buttons. */
function announce() {
  let mine: MutationObserver | undefined;
  const gone = () => {
    if (watching === mine) stopWatching();
  };
  const queries = [...failed.values()].flatMap((set) => [...set]);
  const old = queries.some(({ state }) => state.data !== undefined);
  const missing = queries.some(({ state }) => state.data === undefined);
  toast.error(
    `Could not ${missing ? 'load' : 'refresh'} ${list([...failed.keys()])}`,
    {
      id: TOAST_ID,
      description: old ? 'What you see may be old or incomplete.' : undefined,
      duration: 10_000,
      action: { label: 'Retry', onClick: retry },
      onDismiss: gone,
      onAutoClose: gone,
    },
  );
  // One that opens later sends it away until it closes.
  whenDialog(true, () => {
    toast.dismiss(TOAST_ID);
    whenDialog(false, announce);
  });
  mine = watching;
}

/**
 * One notification for reads that fail out of sight, naming what is missing
 * or old. Polls repeat every few seconds, so a read that keeps failing is not
 * announced again until it has worked in between.
 */
export function reportReadFailure(error: unknown, query: AnyQuery) {
  const read = readOf(query);
  if (read) {
    if (shownInPage(read, query)) return;
    if (
      read.optional &&
      error instanceof ApiError &&
      (error.status === 400 || error.status === 404)
    ) {
      return;
    }
  }
  const what = nameOf(query, read);
  const known = failed.get(what);
  if (known) {
    known.add(query);
    return;
  }
  failed.set(what, new Set([query]));
  whenDialog(false, announce);
}

/** Withdraws the notification once everything it named has loaded. */
export function reportReadSuccess(query: AnyQuery) {
  if (failed.size === 0) return;
  failed.delete(nameOf(query, readOf(query)));
  if (failed.size > 0) return;
  stopWatching();
  toast.dismiss(TOAST_ID);
}
