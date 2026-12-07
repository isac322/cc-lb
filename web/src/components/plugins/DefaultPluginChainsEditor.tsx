import { Popover as BasePopover } from '@base-ui/react/popover';
import { Radio as BaseRadio } from '@base-ui/react/radio';
import { RadioGroup as BaseRadioGroup } from '@base-ui/react/radio-group';
import { useIsMutating, useQueryClient } from '@tanstack/react-query';
import { ArrowDown, ArrowUp, Plus, Trash2 } from 'lucide-react';
import { type ReactNode, useMemo, useState } from 'react';
import { toast } from 'sonner';
import {
  type ChainSlot,
  DEFAULT_CHAIN_MUTATION_KEY,
  type DefaultPluginChainEntry,
  type PluginEntry,
  qk,
  useDefaultPluginChain,
  useDeleteDefaultChainEntry,
  useInsertDefaultChainEntry,
  usePluginRegistry,
  useReorderDefaultChain,
  useReplaceDefaultShape,
} from '../../lib/queries';
import { undoToast } from '../../lib/undoToast';
import { HelpIcon } from '../ui/HelpIcon';
import {
  Badge,
  Button,
  buttonClassName,
  Card,
  cx,
  IconButton,
  Notice,
  Section,
  Skeleton,
  Spinner,
} from '../ui/primitives';

function pluginSupportsSlot(plugin: PluginEntry, slot: ChainSlot): boolean {
  return Boolean(plugin.supported_slots?.includes(slot));
}

function DefaultRadioMark({ isMutating }: { isMutating: boolean }) {
  if (isMutating) {
    return <Spinner className="size-3.5 text-accent" />;
  }
  return (
    <span className="flex size-4 items-center justify-center rounded-full border border-subtle-strong">
      <BaseRadio.Indicator className="size-2 rounded-full bg-accent" />
    </span>
  );
}

function DefaultShapeRadioCard({
  value,
  name,
  desc,
  isBuiltin,
  isActive,
  isMutating,
  disabled,
}: {
  value: string;
  name: string;
  desc: string;
  isBuiltin?: boolean;
  isActive: boolean;
  isMutating: boolean;
  disabled: boolean;
}) {
  return (
    <li>
      <label
        className={cx(
          'flex cursor-pointer items-start gap-3 px-4 py-3.5 transition-colors',
          isActive ? 'bg-selected' : 'hover:bg-hover-bg',
          disabled ? 'pointer-events-none control-disabled' : '',
        )}
      >
        <BaseRadio.Root
          className="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center focus-visible:outline-2 focus-visible:outline-accent"
          disabled={disabled}
          value={value}
        >
          <DefaultRadioMark isMutating={isMutating} />
        </BaseRadio.Root>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span
              className={cx(
                'truncate text-body font-medium',
                disabled ? 'text-text-faint' : 'text-text',
              )}
            >
              {name}
            </span>
            {isBuiltin ? <Badge tone="neutral">Built-in</Badge> : null}
          </div>
          <div
            className={cx(
              'mt-0.5 text-body-sm',
              disabled ? 'text-text-faint' : 'text-text-muted',
            )}
          >
            {desc}
          </div>
        </div>
      </label>
    </li>
  );
}

function DefaultRouterChainEditor({
  onNavigateToPlugin,
  className,
}: {
  onNavigateToPlugin?: (id: string) => void;
  className?: string;
}) {
  const qc = useQueryClient();
  const chain = useDefaultPluginChain('router');
  const registry = usePluginRegistry();
  const insert = useInsertDefaultChainEntry();
  const undoInsert = useInsertDefaultChainEntry({ suppressErrorToast: true });
  const reorder = useReorderDefaultChain();
  const del = useDeleteDefaultChainEntry();
  const [pickerOpen, setPickerOpen] = useState(false);

  const entries = useMemo<DefaultPluginChainEntry[]>(
    () => [...(chain.data?.entries ?? [])].sort((a, b) => a.order - b.order),
    [chain.data],
  );
  const registryEntries = registry.data?.entries ?? [];
  const routerPlugins = useMemo(
    () => registryEntries.filter((p) => pluginSupportsSlot(p, 'router')),
    [registryEntries],
  );

  const activeDefaultChainWrites = useIsMutating({
    mutationKey: DEFAULT_CHAIN_MUTATION_KEY,
  });
  const isBusy =
    insert.isPending ||
    undoInsert.isPending ||
    reorder.isPending ||
    del.isPending ||
    activeDefaultChainWrites > 0;
  const insertingPluginId = insert.isPending
    ? (insert.variables?.wasm_registry_id ?? null)
    : null;
  const deletingEntryId = del.isPending ? (del.variables?.id ?? null) : null;
  const initialError = chain.isError && chain.data === undefined;
  const staleRefreshError = chain.isError && chain.data !== undefined;
  const routerWriteBlocked =
    isBusy || staleRefreshError || chain.isFetching || chain.isPaused;
  const loading = chain.isLoading && chain.data === undefined;

  const swapAndReorder = (indexA: number, indexB: number) => {
    if (routerWriteBlocked) return;
    const itemA = entries[indexA];
    const itemB = entries[indexB];
    if (!itemA || !itemB) return;
    const next = [...entries];
    next[indexA] = itemB;
    next[indexB] = itemA;
    reorder.mutate(
      next.map((entry, idx) => ({
        id: entry.id,
        order: (idx + 1) * 100,
        expected_revision: entry.revision,
      })),
    );
  };

  const addFilter = (plugin: PluginEntry) => {
    if (routerWriteBlocked) return;
    insert.mutate(
      {
        slot: 'router',
        wasm_registry_id: plugin.id,
        position: 'last',
      },
      {
        onSuccess: (created) => {
          setPickerOpen(false);
          undoToast({
            message: `Added ${plugin.name} to default router chain`,
            onUndo: () => {
              void del
                .mutateAsync({ id: created.id, revision: created.revision })
                .then(
                  () => {
                    toast.success(`Removed ${plugin.name} from default chain`);
                  },
                  () => {},
                );
            },
          });
        },
      },
    );
  };

  const removeFilter = (entry: DefaultPluginChainEntry, name: string) => {
    if (routerWriteBlocked) return;
    const index = entries.findIndex((item) => item.id === entry.id);
    const beforeId =
      index >= 0 && index + 1 < entries.length
        ? entries[index + 1]?.id
        : undefined;
    const afterId = index > 0 ? entries[index - 1]?.id : undefined;
    const restorePosition: 'first' | { before: string } | { after: string } =
      beforeId ? { before: beforeId } : afterId ? { after: afterId } : 'first';

    del.mutate(
      { id: entry.id, revision: entry.revision },
      {
        onSuccess: () =>
          undoToast({
            message: `Removed ${name} from default router chain`,
            onUndo: () => {
              if (
                qc.isMutating({
                  mutationKey: [...DEFAULT_CHAIN_MUTATION_KEY, 'insert'],
                }) > 0
              ) {
                toast.error(
                  `Cannot restore ${name} while another filter is being added`,
                );
                return;
              }
              const routerState = qc.getQueryState<{
                entries: DefaultPluginChainEntry[];
              }>(qk.defaultPluginChain('router'));
              if (
                routerState?.status === 'error' ||
                routerState?.fetchStatus === 'paused' ||
                routerState?.fetchStatus === 'fetching'
              ) {
                toast.error(
                  `Cannot restore ${name} until the default router chain finishes refreshing`,
                );
                return;
              }
              if (
                routerState?.data?.entries.some(
                  (item) =>
                    item.id !== entry.id &&
                    item.wasm_registry_id === entry.wasm_registry_id,
                )
              ) {
                toast.error(`${name} is already in the default router chain`);
                return;
              }
              void undoInsert
                .mutateAsync({
                  slot: 'router',
                  wasm_registry_id: entry.wasm_registry_id,
                  config: entry.config,
                  position: restorePosition,
                })
                .then(
                  () => {
                    toast.success(`Restored ${name} to default router chain`);
                  },
                  (err) => {
                    const error = err as { message?: string };
                    toast.error(
                      `Could not restore ${name} at original position: ${error?.message ?? 'Conflict'}`,
                    );
                  },
                );
            },
          }),
      },
    );
  };

  const subtitle = loading ? (
    <Skeleton as="span" className="block h-4 w-44" />
  ) : initialError ? (
    'Unavailable'
  ) : entries.length === 0 ? (
    'No filters · new principals start with an empty router chain'
  ) : (
    <span className="tabular-nums">
      {entries.length} {entries.length === 1 ? 'filter' : 'filters'} · copied in
      order when creating principals
    </span>
  );

  const addFilterAction =
    !initialError && !loading ? (
      <BasePopover.Root
        open={pickerOpen}
        onOpenChange={(open) => {
          if (!open && insert.isPending) return;
          setPickerOpen(open);
        }}
      >
        <BasePopover.Trigger
          disabled={routerWriteBlocked}
          className={cx(
            buttonClassName('secondary', 'sm'),
            routerWriteBlocked && 'control-disabled',
          )}
          onClick={(e) => e.stopPropagation()}
        >
          {insert.isPending ? (
            <>
              <Spinner className="size-3.5" />
              <span>Adding...</span>
            </>
          ) : (
            <>
              <Plus className="size-3.5" aria-hidden="true" />
              <span>Add filter</span>
            </>
          )}
        </BasePopover.Trigger>

        <BasePopover.Portal>
          <BasePopover.Positioner align="end" className="z-50" sideOffset={6}>
            <BasePopover.Popup
              className="glass-strong z-50 w-72 rounded-md p-1"
              onClick={(e) => e.stopPropagation()}
            >
              {routerPlugins.length === 0 ? (
                <div className="px-2 py-2 text-body-sm text-text-muted">
                  No router plugins available.
                </div>
              ) : (
                routerPlugins.map((plugin) => {
                  const inChain = entries.some(
                    (e) => e.wasm_registry_id === plugin.id,
                  );
                  const isInserting = insertingPluginId === plugin.id;
                  const disabled = inChain || routerWriteBlocked;
                  return (
                    <button
                      key={plugin.id}
                      type="button"
                      disabled={disabled}
                      onClick={() => addFilter(plugin)}
                      className={cx(
                        'flex w-full flex-col gap-0.5 rounded-sm px-2 py-1.5 text-left text-body transition-colors',
                        'hover:bg-overlay-2 disabled:control-disabled focus-visible:outline-2 focus-visible:outline-accent',
                        isInserting && 'cursor-progress',
                      )}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span
                          className={cx(
                            'truncate font-medium',
                            disabled ? 'text-text-faint' : 'text-text',
                          )}
                        >
                          {plugin.name}
                        </span>
                        {isInserting ? (
                          <Spinner className="size-3 text-text-faint" />
                        ) : inChain ? (
                          <span className="shrink-0 text-caption text-text-faint">
                            In chain
                          </span>
                        ) : null}
                      </div>
                      <span className="truncate text-caption text-text-faint">
                        {plugin.metadata?.purpose ??
                          (plugin.description ||
                            plugin.label ||
                            'Custom router filter')}
                      </span>
                    </button>
                  );
                })
              )}
            </BasePopover.Popup>
          </BasePopover.Positioner>
        </BasePopover.Portal>
      </BasePopover.Root>
    ) : null;

  return (
    <Section
      className={className}
      title="Router"
      subtitle={subtitle}
      action={addFilterAction}
      titleAddon={
        <HelpIcon
          label="Default router chain info"
          text="Copied onto newly created principals (manual creation and Federation JIT provisioning). Existing principals are not modified."
        />
      }
    >
      {initialError ? (
        <Notice
          tone="danger"
          title="Could not load default router chain"
          action={
            <Button size="sm" onClick={() => void chain.refetch()}>
              Retry
            </Button>
          }
        >
          Check the admin connection and try again.
        </Notice>
      ) : loading ? (
        <Card className="p-4">
          <div className="space-y-3" aria-hidden="true">
            <Skeleton className="h-12" />
            <Skeleton className="h-12" />
          </div>
        </Card>
      ) : (
        <div className="space-y-3">
          {staleRefreshError && (
            <Notice
              tone="danger"
              title="Could not refresh default router chain"
              action={
                <Button
                  size="sm"
                  disabled={chain.isFetching}
                  onClick={() => void chain.refetch()}
                >
                  {chain.isFetching ? 'Retrying…' : 'Retry'}
                </Button>
              }
            >
              The default router chain may have changed on the server. Reload
              before saving another change.
            </Notice>
          )}
          <Card>
            {isBusy || chain.isFetching || chain.isPaused ? (
              <div
                role="status"
                className="flex items-center gap-2 border-b border-row px-4 py-2 text-caption text-text-faint"
              >
                <Spinner className="size-3" />
                {insert.isPending
                  ? 'Adding filter...'
                  : del.isPending || undoInsert.isPending
                    ? 'Updating filter...'
                    : reorder.isPending
                      ? 'Reordering steps...'
                      : chain.isPaused
                        ? 'Waiting for connection to refresh default chain...'
                        : 'Refreshing default chain...'}
              </div>
            ) : null}

            {entries.length === 0 ? (
              <div className="px-4 py-8 text-center text-body-sm text-text-muted">
                No default router filters — newly created principals start
                without router filters.
              </div>
            ) : (
              <ul className="divide-y divide-row">
                {entries.map((entry, idx) => {
                  const reg = registryEntries.find(
                    (candidate) => candidate.id === entry.wasm_registry_id,
                  );
                  const pluginName = reg?.name ?? entry.wasm_registry_id;
                  const purpose =
                    reg?.metadata?.purpose ??
                    reg?.description ??
                    reg?.label ??
                    'User-uploaded filter.';
                  return (
                    <li
                      key={entry.id}
                      className="flex items-center gap-3 px-4 py-3.5 max-md:grid max-md:grid-cols-[minmax(0,1fr)_auto] max-md:gap-x-2 max-md:gap-y-0.5"
                    >
                      <div className="w-12 shrink-0 text-caption tabular-nums text-text-faint max-md:col-start-1 max-md:row-start-1 max-md:w-auto">
                        Step {idx + 1}
                      </div>
                      <div className="min-w-0 flex-1 max-md:col-start-1 max-md:row-start-2">
                        <div className="flex items-center gap-2">
                          {onNavigateToPlugin && reg ? (
                            <button
                              type="button"
                              className="truncate rounded-sm text-body font-medium text-text underline decoration-border-strong underline-offset-2 transition-colors hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                              onClick={() => onNavigateToPlugin(reg.id)}
                            >
                              {pluginName}
                            </button>
                          ) : reg ? (
                            <a
                              href={`/plugins?plugin=${reg.id}`}
                              className="truncate rounded-sm text-body font-medium text-text underline decoration-border-strong underline-offset-2 transition-colors hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                            >
                              {pluginName}
                            </a>
                          ) : (
                            <span className="truncate text-body font-medium text-text">
                              {pluginName}
                            </span>
                          )}
                          {reg?.is_builtin ? (
                            <Badge className="shrink-0" tone="neutral">
                              Built-in
                            </Badge>
                          ) : null}
                        </div>
                        <div className="mt-0.5 truncate text-body-sm text-text-muted max-md:line-clamp-2 max-md:whitespace-normal">
                          {purpose}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1 max-md:col-start-2 max-md:row-span-2 max-md:row-start-1">
                        <IconButton
                          label="Move filter up"
                          disabled={idx === 0 || routerWriteBlocked}
                          onClick={() => swapAndReorder(idx, idx - 1)}
                        >
                          <ArrowUp />
                        </IconButton>
                        <IconButton
                          label="Move filter down"
                          disabled={
                            idx === entries.length - 1 || routerWriteBlocked
                          }
                          onClick={() => swapAndReorder(idx, idx + 1)}
                        >
                          <ArrowDown />
                        </IconButton>
                        <IconButton
                          label="Remove filter"
                          className="hover:text-danger-text"
                          disabled={routerWriteBlocked}
                          onClick={() => removeFilter(entry, pluginName)}
                        >
                          {deletingEntryId === entry.id ? (
                            <Spinner className="text-danger-text" />
                          ) : (
                            <Trash2 />
                          )}
                        </IconButton>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </Card>
        </div>
      )}
    </Section>
  );
}

function DefaultShapeSlotEditor({ className }: { className?: string }) {
  const chain = useDefaultPluginChain('shape');
  const registry = usePluginRegistry();
  const replaceShape = useReplaceDefaultShape();
  const [mutatingId, setMutatingId] = useState<string | null>(null);

  const entries = useMemo<DefaultPluginChainEntry[]>(
    () => [...(chain.data?.entries ?? [])].sort((a, b) => a.order - b.order),
    [chain.data],
  );
  const activeEntry = entries[0];
  const shapeCandidates = useMemo(
    () =>
      (registry.data?.entries ?? []).filter((p) =>
        pluginSupportsSlot(p, 'shape'),
      ),
    [registry.data],
  );

  const activeName = activeEntry
    ? (shapeCandidates.find((c) => c.id === activeEntry.wasm_registry_id)
        ?.name ?? activeEntry.wasm_registry_id)
    : 'None';

  const activeDefaultChainWrites = useIsMutating({
    mutationKey: DEFAULT_CHAIN_MUTATION_KEY,
  });
  const shapeWritePending =
    mutatingId !== null ||
    replaceShape.isPending ||
    activeDefaultChainWrites > 0;
  const initialError = chain.isError && chain.data === undefined;
  const staleRefreshError = chain.isError && chain.data !== undefined;
  const shapeWriteBlocked =
    shapeWritePending ||
    staleRefreshError ||
    chain.isFetching ||
    chain.isPaused;
  const loading = chain.isLoading && chain.data === undefined;

  const handleSelect = async (pluginId: string | null) => {
    if (shapeWriteBlocked) return;
    const currentPluginId = activeEntry?.wasm_registry_id ?? null;
    if (pluginId === currentPluginId) return;

    setMutatingId(pluginId ?? 'none');
    try {
      await replaceShape.mutateAsync({
        expected_entry_id: activeEntry?.id ?? null,
        expected_revision: activeEntry?.revision ?? null,
        wasm_registry_id: pluginId,
      });
      const pluginName =
        shapeCandidates.find((c) => c.id === pluginId)?.name ?? pluginId;
      toast.success(
        pluginId
          ? `Default shape set to ${pluginName}`
          : 'Default shape cleared',
      );
    } catch (err) {
      const error = err as { message?: string };
      toast.error(
        `Failed to update default shape: ${error?.message ?? 'Unknown error'}`,
      );
    } finally {
      setMutatingId(null);
    }
  };

  const subtitle = loading ? (
    <Skeleton as="span" className="block h-4 w-36" />
  ) : initialError ? (
    'Unavailable'
  ) : (
    <span>
      Active default: <span className="text-text">{activeName}</span>
    </span>
  );

  return (
    <Section
      className={className}
      title="Shape"
      subtitle={subtitle}
      titleAddon={
        <HelpIcon
          label="Default shape slot info"
          text="Transforms requests and responses for newly created principals; None leaves the router dialect unchanged."
        />
      }
    >
      {initialError ? (
        <Notice
          tone="danger"
          title="Could not load default shape plugin"
          action={
            <Button size="sm" onClick={() => void chain.refetch()}>
              Retry
            </Button>
          }
        >
          Check the admin connection and try again.
        </Notice>
      ) : loading ? (
        <Card className="p-4">
          <div className="space-y-3" aria-hidden="true">
            <Skeleton className="h-12" />
            <Skeleton className="h-12" />
          </div>
        </Card>
      ) : (
        <div className="space-y-3">
          {staleRefreshError && (
            <Notice
              tone="danger"
              title="Could not refresh default shape plugin"
              action={
                <Button
                  size="sm"
                  disabled={chain.isFetching}
                  onClick={() => void chain.refetch()}
                >
                  {chain.isFetching ? 'Retrying…' : 'Retry'}
                </Button>
              }
            >
              The default shape may have changed on the server. Reload before
              saving another change.
            </Notice>
          )}
          <Card>
            <BaseRadioGroup
              className="divide-y divide-row"
              aria-busy={
                shapeWritePending ||
                chain.isFetching ||
                chain.isPaused ||
                undefined
              }
              disabled={shapeWriteBlocked}
              name="default-shape-slot"
              onValueChange={(nextValue) => {
                void handleSelect(nextValue === 'none' ? null : nextValue);
              }}
              render={<ul />}
              value={activeEntry?.wasm_registry_id ?? 'none'}
            >
              <DefaultShapeRadioCard
                value="none"
                name="None"
                desc="New principals start without a shape plugin."
                isActive={!activeEntry}
                isMutating={mutatingId === 'none'}
                disabled={shapeWriteBlocked}
              />
              {shapeCandidates.map((plugin) => (
                <DefaultShapeRadioCard
                  key={plugin.id}
                  value={plugin.id}
                  name={plugin.name}
                  desc={
                    plugin.description || plugin.label || 'Custom shape plugin'
                  }
                  isBuiltin={plugin.is_builtin}
                  isActive={activeEntry?.wasm_registry_id === plugin.id}
                  isMutating={mutatingId === plugin.id}
                  disabled={shapeWriteBlocked}
                />
              ))}
            </BaseRadioGroup>
          </Card>
        </div>
      )}
    </Section>
  );
}

export function DefaultPluginChainsEditor({
  onNavigateToPlugin,
}: {
  onNavigateToPlugin?: (id: string) => void;
}) {
  return (
    <div className="grid grid-cols-1 items-start gap-x-10 gap-y-10 lg:grid-cols-12">
      <DefaultRouterChainEditor
        className="lg:col-span-7"
        onNavigateToPlugin={onNavigateToPlugin}
      />
      <DefaultShapeSlotEditor className="lg:col-span-5" />
    </div>
  );
}

export function DefaultPluginChainsSummary({
  editAction,
}: {
  editAction: ReactNode;
}) {
  const routerChain = useDefaultPluginChain('router');
  const shapeChain = useDefaultPluginChain('shape');
  const registry = usePluginRegistry();

  const loading =
    routerChain.isLoading || shapeChain.isLoading || registry.isLoading;
  const hasError =
    (routerChain.isError && routerChain.data === undefined) ||
    (shapeChain.isError && shapeChain.data === undefined) ||
    (registry.isError && registry.data === undefined);
  const registryEntries = registry.data?.entries ?? [];
  const nameOf = (id: string) =>
    registryEntries.find((entry) => entry.id === id)?.name ?? id;

  const routerNames = [...(routerChain.data?.entries ?? [])]
    .sort((a, b) => a.order - b.order)
    .map((entry) => nameOf(entry.wasm_registry_id));
  const shapeEntry = [...(shapeChain.data?.entries ?? [])].sort(
    (a, b) => a.order - b.order,
  )[0];

  return (
    <div className="well flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-3 py-2.5">
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5 text-label font-medium text-text">
          <span>New principal plugins</span>
          <HelpIcon
            label="Default plugins info"
            text="Copied onto this principal when created. Changing defaults later does not modify existing principals."
          />
        </div>
        <div className="mt-0.5 text-body-sm text-text-muted">
          {loading ? (
            <Skeleton className="mt-1 h-4 w-48" />
          ) : hasError ? (
            <span>Unavailable</span>
          ) : (
            <>
              <span>
                Router:{' '}
                <span className="text-text">
                  {routerNames.length > 0 ? routerNames.join(', ') : 'None'}
                </span>
              </span>
              <span className="mx-1.5 text-text-faint">·</span>
              <span>
                Shape:{' '}
                <span className="text-text">
                  {shapeEntry ? nameOf(shapeEntry.wasm_registry_id) : 'None'}
                </span>
              </span>
            </>
          )}
        </div>
      </div>
      <div className="shrink-0">{editAction}</div>
    </div>
  );
}
