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
  DialogDescription,
  DialogTitle,
} from '@ui-sdk/react/dialog';
import { defaultFilter } from 'cmdk';
import {
  AlertTriangle,
  ArrowUpDown,
  CornerDownLeft,
  type LucideIcon,
  Plug,
  Plus,
  Server,
  Settings,
  Users,
  X,
} from 'lucide-react';
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useEffect,
  useState,
} from 'react';
import { useDesignNavigation } from '../designs/registry';
import { useOrdinaryPermission } from '../lib/authSession';
import { usePrincipals, useUpstreams } from '../lib/queries';
import { UpstreamPlanCaption } from './upstreams/UpstreamPlanCaption';

type PaletteItem = CommandDataItem & {
  Icon?: LucideIcon;
  content?: ReactNode;
  path?: string;
  search?: Record<string, unknown>;
};

// Keep the original search scores; the SDK orders items and groups by them.
const rankCommand: ListFilter = (item, query) =>
  defaultFilter(item.label, query);

export interface CommandPaletteProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export function CommandPalette({ open, onOpenChange }: CommandPaletteProps) {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const navigate = useNavigate();
  const upstreams = useUpstreams();
  const principals = usePrincipals();
  const { items: navItems } = useDesignNavigation('desktop');
  const [command] = useState(createCommandController);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        onOpenChange(!open);
      }
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [open, onOpenChange]);

  const byValue = new Map<string, PaletteItem>();
  const group = (label: string, items: PaletteItem[]): CommandDataGroup => {
    for (const item of items) byValue.set(item.value, item);
    return { type: 'group', label, items };
  };

  const items = [
    group(
      'Pages',
      navItems.map(({ path, params, label, Icon, id, search }) => {
        const target =
          path === '/providers/$provider'
            ? `/providers/${params?.provider ?? 'anthropic'}`
            : path;
        return {
          value: `page:${id ?? `${target}:${label}`}`,
          label: `Go to ${label}`,
          // Keep the original text-node boundary for glyph positioning.
          content: <>Go to {label}</>,
          Icon,
          path: target,
          search,
        };
      }),
    ),
    group('Actions', [
      {
        value: 'action:connect',
        label: 'Connect local client',
        Icon: Plug,
        path: '/connect',
      },
      {
        value: 'action:errors',
        label: 'Filter error logs',
        Icon: AlertTriangle,
        path: '/logs',
        search: { status: 'errors' },
      },
      {
        value: 'action:proxy-url',
        label: 'Configure public proxy URL',
        Icon: Settings,
        path: '/settings',
        search: { category: 'network', field: 'listener.public_proxy_url' },
      },
      {
        value: 'action:workload-identities',
        label: 'Workload identities (WIF)',
        Icon: Settings,
        path: '/settings#workload-identities',
      },
      ...(can('upstreams:create')
        ? [
            {
              value: 'action:create-upstream',
              label: 'Create upstream',
              Icon: Plus,
              path: '/upstreams?action=new',
            },
          ]
        : []),
      ...(can('principals:create')
        ? [
            {
              value: 'action:create-principal',
              label: 'Create principal',
              Icon: Plus,
              path: '/principals?action=new',
            },
          ]
        : []),
      ...(can('plugins:upload')
        ? [
            {
              value: 'action:upload-plugin',
              label: 'Open plugin upload',
              Icon: Plus,
              path: '/plugins?action=upload',
            },
          ]
        : []),
    ]),
    group(
      'Upstreams',
      upstreams.isLoading
        ? [
            {
              value: 'upstream:loading',
              label: 'Loading upstreams…',
              disabled: true,
            },
          ]
        : (upstreams.data?.upstreams ?? []).map((upstream) => ({
            value: `upstream:${upstream.id}`,
            label: [
              `upstream-${upstream.name}`,
              upstream.credential_mode === 'wif' ? 'wif' : null,
              upstream.wif_config?.identity_id,
              upstream.vertex?.project_id,
            ]
              .filter(Boolean)
              .join(' '),
            Icon: Server,
            path: `/upstreams?selectedId=${upstream.id}`,
            content: (
              <>
                <span className="min-w-0 truncate">{upstream.name}</span>
                <span className="ml-auto shrink-0 text-caption text-text-faint">
                  <UpstreamPlanCaption
                    mayReadAccount={mayReadAccount}
                    showCredentialIcon={false}
                    upstream={upstream}
                  />
                </span>
              </>
            ),
          })),
    ),
    group(
      'Principals',
      principals.isLoading
        ? [
            {
              value: 'principal:loading',
              label: 'Loading principals…',
              disabled: true,
            },
          ]
        : (principals.data?.principals ?? []).map((principal) => ({
            value: `principal:${principal.id}`,
            label: `principal-${principal.name}`.trim(),
            Icon: Users,
            path: `/principals?selectedId=${principal.id}`,
            content: (
              <>
                <span className="min-w-0 truncate">{principal.name}</span>
                <span className="ml-auto shrink-0 font-mono text-data text-text-faint">
                  {principal.kind}
                </span>
              </>
            ),
          })),
    ),
  ];

  const run = (value: string) => {
    const item = byValue.get(value);
    if (!item?.path) return;
    onOpenChange(false);
    void navigate({ to: item.path as never, search: item.search as never });
  };

  const onKeyDownCapture = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    // Escape closes the palette immediately, even with a nonempty query.
    if (event.key === 'Escape') {
      event.preventDefault();
      onOpenChange(false);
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

    // Normal arrows and Enter belong to the SDK. Keep cmdk's extra shortcuts.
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
    <Dialog onOpenChange={onOpenChange} open={open}>
      <DialogBackdrop className="fixed inset-0 z-50 bg-modal-backdrop" />
      {/* Phones: a full-screen sheet (input on top, results to the bottom
          edge) so the keyboard never hides the list under a floating card.
          From `md`: a centred 36rem panel near the top. */}
      <DialogContent
        initialFocus={'[data-slot="command-input"]'}
        className="fixed inset-x-0 top-0 z-50 h-dvh outline-none md:inset-x-auto md:top-[5vh] md:left-1/2 md:h-auto md:w-[calc(100%-2rem)] md:max-w-xl md:-translate-x-1/2"
      >
        <DialogTitle className="sr-only">Command palette</DialogTitle>
        <DialogDescription className="sr-only">
          Search resources or run commands
        </DialogDescription>
        <Command
          controller={command}
          items={items}
          filter={rankCommand}
          loop={false}
          onAction={run}
          onKeyDownCapture={onKeyDownCapture}
          className="glass-strong grid h-full grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden max-md:rounded-none max-md:border-0 md:h-auto md:max-h-[min(700px,80vh)] md:rounded-md"
        >
          <div className="flex items-center gap-2 px-4 h-12 border-b border-subtle">
            <CommandInput
              aria-label="Command palette"
              autoCorrect="off"
              placeholder="Search resources or run commands…"
              className="flex-1 self-stretch bg-transparent text-body text-text placeholder:text-text-faint outline-none"
            />
            <kbd className="hidden md:inline font-sans text-caption text-text-faint border border-subtle px-1.5 rounded-sm">
              Esc
            </kbd>
            <DialogClose
              aria-label="Close"
              className="-mr-2 md:mr-0 inline-flex shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors h-11 w-11 md:h-8 md:w-8 hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
            >
              <X className="w-4 h-4" aria-hidden="true" />
            </DialogClose>
          </div>
          <div data-command-results="" style={{ paddingBottom: '0.5rem' }}>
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
                        const value =
                          typeof option === 'string' ? option : option.value;
                        const item = byValue.get(value);
                        if (!item) return null;
                        const { Icon, content, disabled, label } = item;
                        return (
                          <CommandItem
                            key={value}
                            value={value}
                            data-value={value}
                            label={label}
                            disabled={disabled}
                          >
                            {Icon ? (
                              <Icon
                                className="w-4 h-4 text-text-faint"
                                aria-hidden="true"
                              />
                            ) : null}
                            {content ?? label}
                          </CommandItem>
                        );
                      })}
                    </CommandGroup>
                  ) : null,
                )
              }
            </CommandList>
          </div>
          <div className="hidden md:flex items-center justify-between px-4 h-9 border-t border-subtle text-caption text-text-faint">
            <div className="flex items-center gap-3">
              <span className="inline-flex items-center gap-1">
                <ArrowUpDown className="size-3" aria-hidden="true" /> Navigate
              </span>
              <span className="inline-flex items-center gap-1">
                <CornerDownLeft className="size-3" aria-hidden="true" /> Select
              </span>
            </div>
            <span>Esc to close</span>
          </div>
        </Command>
      </DialogContent>
    </Dialog>
  );
}
