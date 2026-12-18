import { Dialog as BaseDialog } from '@base-ui/react/dialog';
import { useNavigate } from '@tanstack/react-router';
import { Command } from 'cmdk';
import {
  AlertTriangle,
  ArrowUpDown,
  CornerDownLeft,
  Plug,
  Plus,
  Server,
  Settings,
  Users,
  X,
} from 'lucide-react';
import { useEffect } from 'react';
import { useDesignNavigation } from '../designs/registry';
import { useOrdinaryPermission } from '../lib/authSession';
import { usePrincipals, useUpstreams } from '../lib/queries';
import { UpstreamPlanCaption } from './upstreams/UpstreamPlanCaption';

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

  const go = (path: string, search?: Record<string, unknown>) => {
    onOpenChange(false);
    void navigate({ to: path as never, search: search as never });
  };

  return (
    <BaseDialog.Root onOpenChange={onOpenChange} open={open}>
      <BaseDialog.Portal>
        <BaseDialog.Backdrop className="fixed inset-0 z-50 bg-modal-backdrop" />
        {/* Phones: a full-screen sheet (input on top, results to the bottom
            edge) so the keyboard never hides the list under a floating card.
            From `md`: a centred 36rem panel near the top. */}
        <BaseDialog.Popup className="fixed inset-x-0 top-0 z-50 h-dvh outline-none md:inset-x-auto md:top-[5vh] md:left-1/2 md:h-auto md:w-[calc(100%-2rem)] md:max-w-xl md:-translate-x-1/2">
          <BaseDialog.Title className="sr-only">
            Command palette
          </BaseDialog.Title>
          <BaseDialog.Description className="sr-only">
            Search resources or run commands
          </BaseDialog.Description>
          <Command
            label="Command palette"
            className="glass-strong grid h-full grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden max-md:rounded-none max-md:border-0 md:h-auto md:max-h-[min(700px,80vh)] md:rounded-md"
          >
            <div className="flex items-center gap-2 px-4 h-12 border-b border-subtle">
              <Command.Input
                placeholder="Search resources or run commands…"
                autoFocus
                className="flex-1 self-stretch bg-transparent text-body text-text placeholder:text-text-faint outline-none"
              />
              <kbd className="hidden md:inline font-sans text-caption text-text-faint border border-subtle px-1.5 rounded-sm">
                Esc
              </kbd>
              <BaseDialog.Close
                aria-label="Close"
                className="-mr-2 md:mr-0 inline-flex shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors h-11 w-11 md:h-8 md:w-8 hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
              >
                <X className="w-4 h-4" aria-hidden="true" />
              </BaseDialog.Close>
            </div>
            <Command.List
              className="overflow-y-auto"
              style={{ paddingBottom: '0.5rem' }}
            >
              <Command.Empty>No matches found.</Command.Empty>
              <Command.Group heading="Pages">
                {navItems.map((item) => {
                  const Icon = item.Icon;
                  const target =
                    item.path === '/providers/$provider'
                      ? `/providers/${(item as { params?: { provider?: string } }).params?.provider ?? 'anthropic'}`
                      : item.path;
                  return (
                    <Command.Item
                      key={
                        (item as { id?: string }).id ??
                        `${target}:${item.label}`
                      }
                      onSelect={() =>
                        go(
                          target,
                          (item as { search?: Record<string, unknown> }).search,
                        )
                      }
                    >
                      <Icon
                        className="w-4 h-4 text-text-faint"
                        aria-hidden="true"
                      />
                      Go to {item.label}
                    </Command.Item>
                  );
                })}
              </Command.Group>
              <Command.Group heading="Actions">
                <Command.Item onSelect={() => go('/connect')}>
                  <Plug className="w-4 h-4 text-text-faint" />
                  Connect local client
                </Command.Item>
                <Command.Item
                  onSelect={() => go('/logs', { status: 'errors' })}
                >
                  <AlertTriangle className="w-4 h-4 text-text-faint" />
                  Filter error logs
                </Command.Item>
                <Command.Item
                  onSelect={() =>
                    go('/settings', {
                      category: 'network',
                      field: 'listener.public_proxy_url',
                    })
                  }
                >
                  <Settings className="w-4 h-4 text-text-faint" />
                  Configure public proxy URL
                </Command.Item>
                {can('upstreams:create') ||
                can('upstream_credentials:update') ? (
                  <Command.Item onSelect={() => go('/upstreams?action=new')}>
                    <Plus className="w-4 h-4 text-text-faint" />
                    Create upstream
                  </Command.Item>
                ) : null}
                {can('principals:create') ? (
                  <Command.Item onSelect={() => go('/principals?action=new')}>
                    <Plus className="w-4 h-4 text-text-faint" />
                    Create principal
                  </Command.Item>
                ) : null}
                {can('plugins:upload') ? (
                  <Command.Item onSelect={() => go('/plugins?action=upload')}>
                    <Plus className="w-4 h-4 text-text-faint" />
                    Open plugin upload
                  </Command.Item>
                ) : null}
              </Command.Group>
              <Command.Group heading="Upstreams">
                {upstreams.isLoading ? (
                  <Command.Item disabled>Loading upstreams…</Command.Item>
                ) : (
                  (upstreams.data?.upstreams ?? []).map((u) => (
                    <Command.Item
                      key={u.id}
                      value={`upstream-${u.name}`}
                      onSelect={() => go(`/upstreams?selectedId=${u.id}`)}
                    >
                      <Server className="w-4 h-4 text-text-faint" />
                      <span className="min-w-0 truncate">{u.name}</span>
                      <span className="ml-auto shrink-0 text-caption text-text-faint">
                        <UpstreamPlanCaption
                          mayReadAccount={mayReadAccount}
                          showCredentialIcon={false}
                          upstream={u}
                        />
                      </span>
                    </Command.Item>
                  ))
                )}
              </Command.Group>
              <Command.Group heading="Principals">
                {principals.isLoading ? (
                  <Command.Item disabled>Loading principals…</Command.Item>
                ) : (
                  (principals.data?.principals ?? []).map((p) => (
                    <Command.Item
                      key={p.id}
                      value={`principal-${p.name}`}
                      onSelect={() => go(`/principals?selectedId=${p.id}`)}
                    >
                      <Users className="w-4 h-4 text-text-faint" />
                      <span className="min-w-0 truncate">{p.name}</span>
                      <span className="ml-auto shrink-0 font-mono text-data text-text-faint">
                        {p.kind}
                      </span>
                    </Command.Item>
                  ))
                )}
              </Command.Group>
            </Command.List>
            <div className="hidden md:flex items-center justify-between px-4 h-9 border-t border-subtle text-caption text-text-faint">
              <div className="flex items-center gap-3">
                <span className="inline-flex items-center gap-1">
                  <ArrowUpDown className="size-3" aria-hidden="true" /> Navigate
                </span>
                <span className="inline-flex items-center gap-1">
                  <CornerDownLeft className="size-3" aria-hidden="true" />{' '}
                  Select
                </span>
              </div>
              <span>Esc to close</span>
            </div>
          </Command>
        </BaseDialog.Popup>
      </BaseDialog.Portal>
    </BaseDialog.Root>
  );
}
