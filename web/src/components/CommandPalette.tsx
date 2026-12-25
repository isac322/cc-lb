import { useNavigate } from '@tanstack/react-router';
import {
  Command,
  type CommandDataGroup,
  type CommandDataItem,
  CommandEmpty,
  CommandGroup,
  CommandGroupLabel,
  CommandInput,
  CommandItem,
  CommandList,
  createCommandController,
  type ListFilter,
} from '@ui-sdk/react/command';
import {
  Dialog,
  DialogBackdrop,
  DialogClose,
  DialogContent,
  DialogTitle,
} from '@ui-sdk/react/dialog';
import {
  ArrowUpRight,
  ChartNoAxesColumn,
  CircleAlert,
  Eye,
  KeyRound,
  LoaderCircle,
  Lock,
  LogOut,
  type LucideIcon,
  Monitor,
  Moon,
  Plus,
  RotateCcw,
  Search,
  Server,
  Settings,
  Sun,
  Users,
  X,
} from 'lucide-react';
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { useDesignNavigation, usePageAccess } from '../designs/registry';
import type { NavGroup } from '../designs/types';
import { type ConfigEditorResponse, isPermissionDenied } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import {
  couponInventoryForUpstream,
  useCouponInventory,
} from '../lib/couponInventory';
import { useCouponNow } from '../lib/couponNudge';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { logsLink } from '../lib/links';
import { capabilitiesOf, PROVIDER_LABELS, providerOf } from '../lib/providers';
import {
  type Principal,
  useConfigEditor,
  usePrincipals,
  useUpstreams,
} from '../lib/queries';
import { RBAC } from '../lib/rbac';
import { PRINCIPAL_ROUTER_ANCHOR } from '../lib/requestErrorCodes';
import { type Theme, useTheme } from '../lib/theme';
import { useOverlayHistory } from './kit/useOverlayHistory';
import { DOCS_LINKS } from './layout/glossary';
import { IDENTITY_PROVIDER_NAMES } from './layout/navItems';
import { PAGE_TITLE_SELECTOR } from './layout/pageTitle';
import { isModShortcut } from './layout/shortcuts';
import { useSignOut } from './layout/signOut';
import type { SettingIndexEntry } from './settings-config/settingRows';
import { ProviderLogo } from './ui/ProviderLogo';
import { cx } from './ui/primitives';
import { useStrayPress } from './ui/strayPress';
import { UpstreamPlanCaption } from './upstreams/UpstreamPlanCaption';

interface PaletteTarget {
  to: string;
  params?: Record<string, unknown>;
  search?: Record<string, unknown>;
  hash?: string;
}

type PaletteItem = CommandDataItem & {
  value: string;
  label: string;
  icon?: ReactNode;
  /** One plain line on what the entry is or does. */
  description?: ReactNode;
  /** Other words that find the entry. */
  synonyms?: readonly string[];
  /** Listed below every other kind of match. */
  minor?: boolean;
  /** Things this entry is about; their words count like the label's. */
  names?: readonly string[];
  /** Made from the query itself, so it always matches. */
  fromQuery?: boolean;
  /** Its ID, which puts it first when pasted whole. */
  id?: string;
  /** Says that a list is incomplete, so no search hides it. */
  gap?: boolean;
} & (
    | { target: PaletteTarget }
    | { run: () => void }
    /** Continues in the search field instead of closing. */
    | { prefill: string }
    | { disabled: true }
  );

const PRINCIPAL_KIND: Record<Principal['kind'], string> = {
  human: 'Person',
  machine: 'Service',
  admin: 'Admin client',
};

const THEMES: readonly { theme: Theme; label: string; Icon: LucideIcon }[] = [
  { theme: 'dark', label: 'Night theme', Icon: Moon },
  { theme: 'light', label: 'Day theme', Icon: Sun },
  { theme: 'system', label: 'System theme', Icon: Monitor },
];

/** Request, session and thread IDs as cc-lb and the coding tools write them. */
const ID_PATTERN =
  /^(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|[0-9a-f]{24,64}|(?:req|msg|sess?|session|resp|thread)[_-][\w-]{6,})$/i;

function glyph(Icon: LucideIcon) {
  return (
    <Icon
      className="size-4 shrink-0 text-text-faint"
      strokeWidth={1.75}
      aria-hidden="true"
    />
  );
}

/** The row that stands for a list that has not been read, if it has not. */
function listGap(
  what: string,
  query: { data: unknown; isLoading: boolean; error: unknown },
): PaletteItem[] | null {
  if (query.data) return null;
  const failed = query.error != null && !isPermissionDenied(query.error);
  if (!query.isLoading && !failed) return null;
  return [
    {
      value: `gap:${what}`,
      label: failed ? `Could not load ${what}` : `Loading ${what}…`,
      icon: glyph(failed ? CircleAlert : LoaderCircle),
      gap: true,
      disabled: true,
    },
  ];
}

/** Lifts pages, objects and actions above any `minor` entry. */
const MAJOR = 2;

/**
 * Every typed word must appear, in any order: best at the start of a word of
 * the label or of a name, then inside the label, then in a synonym. 0 drops
 * the entry.
 */
function matchScore(item: PaletteItem, query: string): number {
  if (item.gap) return Number.MIN_VALUE;
  if (item.id !== undefined && item.id.toLowerCase() === query.toLowerCase())
    return MAJOR + 4;
  if (item.fromQuery) return MAJOR + 3;
  const label = item.label.toLowerCase();
  const names = (item.names ?? []).join(' ').toLowerCase();
  const synonyms = [...(item.synonyms ?? []), names].join(' ').toLowerCase();
  let total = 0;
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  for (const word of words) {
    const starts = (text: string) =>
      text.startsWith(word) || text.includes(` ${word}`);
    // "key" means a key, not Keycloak.
    const named = word.length > 3 && starts(names);
    const score =
      starts(label) || named
        ? 1
        : label.includes(word)
          ? 0.7
          : starts(synonyms)
            ? 0.5
            : synonyms.includes(word)
              ? 0.3
              : 0;
    if (score === 0) return 0;
    total += score;
  }
  if (words.length === 0) return 1;
  return (
    (item.minor ? 0 : MAJOR) +
    total / words.length +
    (label === query.toLowerCase()
      ? 1
      : label.startsWith(query.toLowerCase())
        ? 0.5
        : 0)
  );
}

/**
 * Settings fields as entries. The schema model is large and only Settings
 * needs it otherwise, so it loads with the first search.
 */
function useSettingsItems(searching: boolean): PaletteItem[] {
  const can = useOrdinaryPermission();
  const editor = useConfigEditor();
  const [loaded, setLoaded] = useState<{
    index: (data: ConfigEditorResponse) => readonly SettingIndexEntry[];
    rows: typeof import('./settings-config/settingRows');
  } | null>(null);
  useEffect(() => {
    if (!searching || loaded) return;
    let current = true;
    void Promise.all([
      import('../lib/configEditorModel'),
      import('./settings-config/settingRows'),
    ]).then(([{ buildConfigEditorModel }, rows]) => {
      if (current)
        setLoaded({
          index: (data) =>
            rows.indexSettings(buildConfigEditorModel(data), data.schema),
          rows,
        });
    });
    return () => {
      current = false;
    };
  }, [searching, loaded]);
  return useMemo(() => {
    if (!searching || !loaded) return [];
    const item = (
      key: string,
      label: string,
      group: string,
      words: readonly string[],
      search: Record<string, unknown>,
    ): PaletteItem => ({
      value: `setting:${key}`,
      label,
      description: `Setting, ${group}`,
      synonyms: ['settings', group, ...words],
      minor: true,
      icon: glyph(Settings),
      target: { to: '/settings', search },
    });
    const inFile = editor.data ? loaded.index(editor.data) : [];
    const { OTHER_SETTINGS, mayOpenPlace } = loaded.rows;
    return [
      ...inFile.map(({ path, label, place, group, words }) =>
        item(path, label, group, words, { category: place, field: path }),
      ),
      ...OTHER_SETTINGS.filter(
        ({ key, place }) =>
          // Workload identities are an action of their own.
          key !== 'credentials.wif' && mayOpenPlace(place, can),
      ).map(({ key, label, breadcrumb, words, place }) =>
        item(key, label, breadcrumb, [words], { category: place }),
      ),
    ];
  }, [searching, loaded, editor.data, can]);
}

export interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** What is already typed when it opens. */
  initialQuery?: string;
}

export function CommandPalette({
  open,
  onOpenChange,
  initialQuery = '',
}: CommandPaletteProps) {
  // Leaving for a page puts focus on its title instead of the old trigger.
  const [leaving, setLeaving] = useState(false);
  const isStray = useStrayPress(open);
  useOverlayHistory(open, () => onOpenChange(false));

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (isModShortcut(e, 'K')) {
        e.preventDefault();
        onOpenChange(!open);
      }
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [open, onOpenChange]);

  useEffect(() => {
    if (open) setLeaving(false);
  }, [open]);

  return (
    <Dialog
      onOpenChange={(next, details) => {
        if (!next && isStray(details)) return details.cancel();
        onOpenChange(next);
      }}
      open={open}
    >
      <DialogBackdrop className="fixed inset-0 z-50 bg-modal-backdrop" />
      {/* Phones: a full-screen sheet (input on top, results to the bottom
          edge) so the keyboard never hides the list under a floating card.
          From `md`: a centred panel near the top. */}
      <DialogContent
        initialFocus={'[data-slot="command-input"]'}
        finalFocus={leaving ? PAGE_TITLE_SELECTOR : 'trigger'}
        className="fixed inset-x-0 top-0 z-50 h-dvh outline-none md:inset-x-auto md:left-1/2 md:top-[8vh] md:h-auto md:w-[calc(100%-2rem)] md:max-w-2xl md:-translate-x-1/2"
      >
        <DialogTitle className="sr-only">Command palette</DialogTitle>
        <PaletteBody
          initialQuery={initialQuery}
          onClose={(left) => {
            setLeaving(left);
            onOpenChange(false);
          }}
        />
      </DialogContent>
    </Dialog>
  );
}

function PaletteBody({
  initialQuery,
  onClose,
}: {
  initialQuery: string;
  onClose: (leaving: boolean) => void;
}) {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const navigate = useNavigate();
  const upstreams = useUpstreams();
  const { byId, needsAction } = useUpstreamStates();
  const principals = usePrincipals();
  const { groups, providers } = useDesignNavigation();
  const accessOf = usePageAccess();
  const { theme, setTheme } = useTheme();
  const signOut = useSignOut();
  const [command] = useState(createCommandController);
  const [query, setQuery] = useState(initialQuery);
  const text = query.trim();
  const searching = text.length > 1;
  const settingsItems = useSettingsItems(searching);

  const mayReset = mayReadAccount && can('upstreams:claim_limit_reset');
  const resetFleet = useCouponInventory(mayReset);
  const now = useCouponNow();

  const mayReadLogs = can('request_events:list');
  const mayReadSettings = can('config:read');
  const mayRoute = can('principals:update') || can('plugin_chains:update');

  const byValue = new Map<string, PaletteItem>();
  const group = (label: string, items: PaletteItem[]): CommandDataGroup => {
    for (const item of items) byValue.set(item.value, item);
    return { type: 'group', label, items };
  };

  const upstreamList = upstreams.data?.upstreams ?? [];
  const principalList = principals.data?.principals ?? [];

  const resets = mayReset
    ? upstreamList.flatMap((upstream) => {
        const left =
          couponInventoryForUpstream({
            upstream,
            fleet: resetFleet.data,
            nowMs: now,
          }).total ?? 0;
        return left > 0 ? [{ upstream, left }] : [];
      })
    : [];

  const lookups: PaletteItem[] =
    mayReadLogs && ID_PATTERN.test(text)
      ? [
          {
            value: `lookup:request:${text}`,
            label: `Open request ${text}`,
            icon: glyph(Search),
            fromQuery: true,
            target: logsLink({ request: text }),
          },
          {
            value: `lookup:session:${text}`,
            label: `Show session ${text}`,
            icon: glyph(Search),
            fromQuery: true,
            target: logsLink({ session: text }),
          },
          {
            value: `lookup:thread:${text}`,
            label: `Show thread ${text}`,
            icon: glyph(Search),
            fromQuery: true,
            target: logsLink({ thread: text }),
          },
        ]
      : [];

  const fixes: PaletteItem[] = needsAction.flatMap(({ upstream, faults }) => {
    const fault = faults.find(({ action }) => action !== null);
    if (!fault?.action) return [];
    const { kind, label, to, search } = fault.action;
    return [
      {
        value: `fix:${upstream.id}`,
        label: `${label === 'Open upstream' ? 'Open' : kind === 'open' ? 'Fix' : label} ${upstream.name}`,
        description: fault.cause,
        synonyms: ['needs action', 'fix', 'sign in', 'repair', 'reauthorize'],
        icon: glyph(CircleAlert),
        target: { to, search },
      },
    ];
  });

  const actions: PaletteItem[] = [
    ...(can('upstreams:create')
      ? [
          {
            value: 'action:create-upstream',
            label: 'Add upstream',
            synonyms: ['create new account subscription connect provider'],
            icon: glyph(Plus),
            target: { to: '/upstreams', search: { action: 'new' } },
          },
        ]
      : []),
    ...(can('principals:create')
      ? [
          {
            value: 'action:create-principal',
            label: 'Add principal',
            synonyms: ['create new user client team member service'],
            icon: glyph(Plus),
            target: { to: '/principals', search: { action: 'new' } },
          },
        ]
      : []),
    ...(can('federation_issuers:write') && can('federation_rules:write')
      ? [
          {
            value: 'action:federation-setup',
            label: 'Federation automated setup',
            names: IDENTITY_PROVIDER_NAMES,
            synonyms: ['add identity provider idp sso oidc sign in agent'],
            icon: glyph(Plus),
            target: { to: '/federation', search: { tab: 'setup' } },
          },
        ]
      : []),
    ...(can('principal_keys:issue') && principalList.length > 0
      ? [
          {
            value: 'action:issue-key',
            label: 'Issue key for…',
            synonyms: ['create new token api credential'],
            icon: glyph(KeyRound),
            prefill: 'Issue key for ',
          },
        ]
      : []),
    ...(mayRoute && principalList.length > 0
      ? [
          {
            value: 'action:edit-routing',
            label: 'Edit routing of…',
            synonyms: ['plugin filter chain principal'],
            icon: glyph(Users),
            prefill: 'Edit routing of ',
          },
        ]
      : []),
    ...(mayReadLogs
      ? [
          {
            value: 'action:errors',
            label: 'Show failed requests',
            synonyms: ['filter error logs 4xx 5xx failures problems'],
            icon: glyph(CircleAlert),
            target: logsLink({ status: 'errors' }),
          },
        ]
      : []),
    ...(mayReadLogs && upstreamList.length + principalList.length > 0
      ? [
          {
            value: 'action:errors-for',
            label: 'Errors for…',
            synonyms: ['filter failed requests logs'],
            icon: glyph(CircleAlert),
            prefill: 'Errors for ',
          },
        ]
      : []),
    ...(can('upstreams:read')
      ? [
          {
            value: 'action:compare-limits',
            label: 'Compare limits',
            synonyms: ['all quota usage table remaining left'],
            icon: glyph(ChartNoAxesColumn),
            target: { to: '/upstreams', search: { compare: true } },
          },
        ]
      : []),
    ...(resets.length > 0
      ? [
          {
            value: 'action:limit-reset',
            label: 'Use a limit reset on…',
            synonyms: ['coupon quota refill clear'],
            icon: glyph(RotateCcw),
            prefill: 'Use a limit reset on ',
          },
        ]
      : []),
    ...(mayReadSettings
      ? [
          {
            value: 'action:proxy-url',
            label: 'Set the public proxy URL',
            synonyms: ['configure proxy address origin hostname network'],
            icon: glyph(Settings),
            target: {
              to: '/settings',
              search: {
                category: 'network',
                field: 'listener.public_proxy_url',
              },
            },
          },
        ]
      : []),
    ...(mayReadSettings
      ? [
          {
            value: 'action:workload-identities',
            label: 'Workload identities',
            synonyms: ['wif provider credentials federation settings'],
            icon: glyph(Settings),
            target: { to: '/settings', hash: 'workload-identities' },
          },
        ]
      : []),
    ...(can('plugins:upload')
      ? [
          {
            value: 'action:upload-plugin',
            label: 'Upload plugin',
            synonyms: ['open install add wasm'],
            icon: glyph(Plus),
            target: { to: '/plugins', search: { action: 'upload' } },
          },
        ]
      : []),
    ...(can(RBAC.rolesRead)
      ? [
          {
            value: 'action:view-as',
            label: 'View as a role',
            synonyms: ['preview test permissions rbac'],
            icon: glyph(Eye),
            target: { to: '/access', search: { tab: 'roles' } },
          },
        ]
      : []),
    ...DOCS_LINKS.map(({ label, href }) => ({
      value: `docs:${href}`,
      label,
      description: 'Opens in a new tab',
      synonyms: ['help docs documentation guide manual support'],
      icon: glyph(ArrowUpRight),
      run: () => {
        window.open(href, '_blank', 'noopener,noreferrer');
      },
    })),
    ...(signOut
      ? [
          {
            value: 'action:sign-out',
            label: 'Sign out',
            synonyms: ['log out logout leave account token'],
            icon: glyph(LogOut),
            run: signOut,
          },
        ]
      : []),
    ...THEMES.map(({ theme: id, label, Icon }) => ({
      value: `theme:${id}`,
      label,
      description: id === theme ? 'In use now' : undefined,
      synonyms: ['dark light mode appearance display colour color'],
      icon: glyph(Icon),
      run: () => setTheme(id),
    })),
  ];

  // One action per object would bury the short list, so these join a search.
  const objectActions: PaletteItem[] = searching
    ? [
        ...resets.map(({ upstream, left }) => ({
          value: `limit-reset:${upstream.id}`,
          label: `Use a limit reset on ${upstream.name}`,
          description: `${left} left`,
          synonyms: ['coupon quota refill clear'],
          icon: glyph(RotateCcw),
          target: {
            to: '/upstreams',
            search: { selectedId: upstream.id, view: 'usage' },
          },
        })),
        ...(mayRoute
          ? principalList.map((principal) => ({
              value: `edit-routing:${principal.id}`,
              label: `Edit routing of ${principal.name}`,
              description: principal.enabled ? undefined : 'Off',
              synonyms: ['plugin filter chain principal'],
              icon: glyph(Users),
              target: {
                to: '/principals',
                search: { selectedId: principal.id, view: 'routing' },
                hash: PRINCIPAL_ROUTER_ANCHOR,
              },
            }))
          : []),
        ...(can('upstreams:update')
          ? upstreamList
              .filter((upstream) => capabilitiesOf(upstream.kind).warmup)
              .map((upstream) => ({
                value: `edit-warm-up:${upstream.id}`,
                label: `Edit warm-up of ${upstream.name}`,
                description: upstream.enabled === false ? 'Off' : undefined,
                synonyms: ['plugin warmup schedule'],
                icon: glyph(Server),
                target: {
                  to: '/upstreams',
                  search: { selectedId: upstream.id, view: 'setup' },
                },
              }))
          : []),
        ...(can('principal_keys:issue')
          ? principalList.map((principal) => ({
              value: `issue-key:${principal.id}`,
              label: `Issue key for ${principal.name}`,
              description: principal.enabled ? undefined : 'Off',
              synonyms: ['create token api credential'],
              icon: glyph(KeyRound),
              target: {
                to: '/principals',
                search: {
                  selectedId: principal.id,
                  view: 'keys',
                  dialog: 'issue-key',
                },
              },
            }))
          : []),
        ...(mayReadLogs ? upstreamList : []).map((upstream) => ({
          value: `errors:upstream:${upstream.id}`,
          label: `Errors for ${upstream.name}`,
          synonyms: ['failed requests logs'],
          icon: glyph(CircleAlert),
          target: logsLink({ upstream: upstream.id, status: 'errors' }),
        })),
        ...(mayReadLogs ? principalList : []).map((principal) => ({
          value: `errors:principal:${principal.id}`,
          label: `Errors for ${principal.name}`,
          description: principal.enabled ? undefined : 'Off',
          synonyms: ['failed requests logs'],
          icon: glyph(CircleAlert),
          target: logsLink({ principal: principal.id, status: 'errors' }),
        })),
      ]
    : [];

  const pagesOf = (id: NavGroup['id']): PaletteItem[] =>
    (groups.find((entry) => entry.id === id)?.items ?? []).map((page) => {
      const { path, label, Icon, keywords, search } = page;
      const access = accessOf(page);
      return {
        value: `page:${path}`,
        label,
        description:
          access === 'open'
            ? undefined
            : access === 'limited'
              ? 'Limited for this role'
              : 'This role cannot open it',
        synonyms: ['go to open', ...keywords],
        icon: glyph(access === 'locked' ? Lock : Icon),
        target: { to: path, search },
      };
    });

  const items = [
    group('From what you typed', lookups),
    group('Needs action', fixes),
    group('Your own tool', pagesOf('connect')),
    group('Pages', pagesOf('main')),
    group(
      'Providers',
      providers.map((provider) => ({
        value: `page:/providers/${provider}`,
        label: PROVIDER_LABELS[provider],
        synonyms: ['go to open overview provider pool limits quota'],
        icon: <ProviderLogo provider={provider} size={16} />,
        target: { to: '/providers/$provider', params: { provider } },
      })),
    ),
    group('Admin', pagesOf('admin')),
    group('Actions', actions),
    group(
      'Upstreams',
      listGap('upstreams', upstreams) ??
        upstreamList.map((upstream) => {
          const provider = providerOf(upstream.kind);
          const fault = byId.get(upstream.id)?.faults[0];
          return {
            value: `upstream:${upstream.id}`,
            id: upstream.id,
            label: upstream.name,
            description: fault ? (
              fault.cause
            ) : (
              <>
                <UpstreamPlanCaption
                  upstream={upstream}
                  mayReadAccount={mayReadAccount}
                  showCredentialIcon={false}
                />
                {upstream.enabled ? null : ', off'}
              </>
            ),
            synonyms: [
              'upstream',
              PROVIDER_LABELS[provider],
              upstream.credential_mode === 'wif' ? 'wif' : '',
              upstream.wif_config?.identity_id ?? '',
              upstream.vertex?.project_id ?? '',
              (mayReadAccount && upstream.account_email) || '',
              upstream.id,
            ],
            icon: <ProviderLogo provider={provider} size={16} />,
            target: {
              to: '/upstreams',
              search: {
                selectedId: upstream.id,
                view: fault?.action?.search.view,
              },
            },
          };
        }),
    ),
    group(
      'Principals',
      listGap('principals', principals) ??
        principalList.map((principal) => ({
          value: `principal:${principal.id}`,
          id: principal.id,
          label: principal.name,
          description: `${PRINCIPAL_KIND[principal.kind]}${principal.enabled ? '' : ', off'}`,
          synonyms: ['principal', principal.id],
          icon: glyph(Users),
          target: {
            to: '/principals',
            search: { selectedId: principal.id },
          },
        })),
    ),
    group('For one upstream or principal', objectActions),
    group('Settings', settingsItems),
  ].filter(({ items: entries }) => entries.length > 0);

  // Its list can arrive after a lookup was highlighted already.
  const exact = [...byValue.values()].find(
    ({ id }) => id !== undefined && id.toLowerCase() === text.toLowerCase(),
  )?.value;
  useEffect(() => {
    if (exact !== undefined) command.setValue(exact);
  }, [exact, command]);

  const filter: ListFilter = (option, search) => {
    const item = byValue.get(option.value);
    if (!item) return 0;
    const typed = search.trim();
    // Its text is typed already, so choosing it would do nothing.
    if (
      'prefill' in item &&
      typed.toLowerCase().startsWith(item.prefill.trim().toLowerCase())
    ) {
      return 0;
    }
    return matchScore(item, typed);
  };

  const run = (value: string) => {
    const item = byValue.get(value);
    if (!item) return;
    if ('prefill' in item) {
      setQuery(item.prefill);
    } else if ('run' in item) {
      item.run();
      onClose(false);
    } else if ('target' in item) {
      onClose(true);
      void navigate(item.target as never);
    }
  };

  const onKeyDownCapture = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    // Escape closes the palette immediately, even with a nonempty query.
    if (event.key === 'Escape') {
      event.preventDefault();
      onClose(false);
      return;
    }
    const edge = event.key === 'Home' ? 0 : event.key === 'End' ? -1 : null;
    const groupStep =
      event.altKey && !event.metaKey
        ? event.key === 'ArrowDown'
          ? 1
          : event.key === 'ArrowUp'
            ? -1
            : 0
        : 0;
    const vimStep = event.ctrlKey
      ? event.key === 'j' || event.key === 'n'
        ? 1
        : event.key === 'p'
          ? -1
          : 0
      : 0;
    if (edge === null && !groupStep && !vimStep) return;
    // Normal arrows and Enter belong to the SDK. Keep the extra shortcuts.
    event.preventDefault();
    const options = Array.from(
      event.currentTarget.querySelectorAll<HTMLElement>(
        '[data-slot="command-item"]:not([aria-disabled="true"]):not([hidden])',
      ),
    );
    let next: HTMLElement | undefined;
    if (edge !== null) {
      next = options.at(edge);
    } else {
      const current = options.findIndex(
        (option) => option.dataset.value === command.getValue(),
      );
      const step = groupStep || vimStep;
      next = options[current + step];
      if (groupStep && current >= 0) {
        const groupSelector = '[data-slot="command-group"]';
        const activeGroup = options[current].closest(groupSelector);
        let index = current + step;
        while (
          options[index] &&
          options[index].closest(groupSelector) === activeGroup
        ) {
          index += step;
        }
        const nextGroup = options[index]?.closest(groupSelector);
        if (nextGroup) {
          next = options.find(
            (option) => option.closest(groupSelector) === nextGroup,
          );
        }
      }
    }
    const value = next?.dataset.value;
    if (value !== undefined) {
      command.setValue(value, {
        reason: 'list-navigation',
        event: event.nativeEvent,
      });
    }
  };

  return (
    <Command
      controller={command}
      items={items}
      filter={filter}
      query={query}
      onQueryChange={setQuery}
      loop={false}
      onAction={run}
      onKeyDownCapture={onKeyDownCapture}
      className="surface-overlay grid h-full grid-rows-[auto_minmax(0,1fr)] overflow-hidden md:h-auto md:max-h-[min(44rem,84vh)] md:rounded-[10px]"
    >
      <div className="flex h-14 items-center gap-3 border-b border-subtle pl-4 pr-2">
        <Search
          className="size-4 shrink-0 text-text-faint"
          strokeWidth={1.75}
          aria-hidden="true"
        />
        <CommandInput
          aria-label="Command palette"
          autoCorrect="off"
          placeholder="Search or paste a request ID"
          className="flex-1 self-stretch bg-transparent text-body text-text outline-none placeholder:text-text-faint max-lg:text-base"
        />
        <DialogClose
          aria-label="Close"
          className="press inline-flex size-11 shrink-0 items-center justify-center rounded-md text-text-muted transition-colors hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2 lg:size-8"
        >
          <X className="size-4" strokeWidth={1.75} aria-hidden="true" />
        </DialogClose>
      </div>
      {/* Focusable, so the keyboard can also scroll it. */}
      <section aria-label="Results" data-command-results="" tabIndex={0}>
        <CommandEmpty>No matches found.</CommandEmpty>
        <CommandList aria-label="Suggestions">
          {({ items: ranked }) =>
            ranked.map((entry) =>
              typeof entry !== 'string' &&
              'type' in entry &&
              entry.type === 'group' ? (
                <CommandGroup key={entry.label}>
                  <CommandGroupLabel>{entry.label}</CommandGroupLabel>
                  {entry.items.map((option) => {
                    const item = byValue.get(
                      typeof option === 'string' ? option : option.value,
                    );
                    return item ? (
                      <PaletteRow key={item.value} item={item} />
                    ) : null;
                  })}
                </CommandGroup>
              ) : null,
            )
          }
        </CommandList>
      </section>
    </Command>
  );
}

function PaletteRow({ item }: { item: PaletteItem }) {
  return (
    <CommandItem
      value={item.value}
      data-value={item.value}
      label={item.label}
      disabled={item.disabled}
    >
      {item.icon}
      <span className="flex min-w-0 flex-1 flex-col md:flex-row md:flex-wrap md:items-baseline md:gap-x-3">
        <span className={cx('wrap-anywhere', !item.disabled && 'font-medium')}>
          {item.label}
        </span>
        {item.description ? (
          <span className="wrap-anywhere text-body-sm text-text-faint">
            {item.description}
          </span>
        ) : null}
      </span>
    </CommandItem>
  );
}
