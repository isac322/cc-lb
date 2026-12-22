import { type ReactNode, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  type DefaultPluginChainEntry,
  type PluginEntry,
  useDefaultPluginChain,
  useDeleteDefaultChainEntry,
  useInsertDefaultChainEntry,
  usePluginRegistry,
  useReorderDefaultChain,
  useReplaceDefaultShape,
} from '../../lib/queries';
import { undoToast } from '../kit/undoToast';
import { Button, cx, Notice, Skeleton } from '../ui/primitives';
import {
  AddFilterMenu,
  ChainAdd,
  ChainNode,
  ChainPath,
  ChainStep,
  ShapeChoice,
} from './slots/ChainPath';
import { pluginSummary, supportsSlot } from './slots/model';

const NO_EDIT = 'You need permission to change plugin chains.';

function inOrder(entries: readonly DefaultPluginChainEntry[] | undefined) {
  return [...(entries ?? [])].sort((a, b) => a.order - b.order);
}

function reorderBody(entries: readonly DefaultPluginChainEntry[]) {
  return entries.map((entry, index) => ({
    id: entry.id,
    order: (index + 1) * 100,
    expected_revision: entry.revision,
  }));
}

function PathSkeleton() {
  return (
    <div
      role="status"
      aria-busy="true"
      aria-label="Loading defaults for new principals"
      className="flex flex-col gap-6"
    >
      {['w-20', 'w-56', 'w-64', 'w-48', 'w-24', 'w-40'].map((width) => (
        <div key={width} className="grid grid-cols-[1.25rem_1fr] gap-x-4">
          <Skeleton className="mx-auto mt-1.5 size-2 rounded-full" />
          <div className="flex flex-col gap-2">
            <Skeleton className={cx('h-4', width)} />
            <Skeleton className="h-4 w-full max-w-md" />
          </div>
        </div>
      ))}
    </div>
  );
}

/** What every new principal starts with, edited in place with Undo. */
export function DefaultPluginChainsEditor({
  onNavigateToPlugin,
}: {
  onNavigateToPlugin?: (id: string) => void;
}) {
  const canEdit = useOrdinaryPermission()('plugin_chains:update');
  const router = useDefaultPluginChain('router');
  const shape = useDefaultPluginChain('shape');
  const registry = usePluginRegistry();
  const insert = useInsertDefaultChainEntry();
  const reorder = useReorderDefaultChain();
  const remove = useDeleteDefaultChainEntry();
  const replaceShape = useReplaceDefaultShape();
  const [savingShape, setSavingShape] = useState<string | null>();
  const pathRef = useRef<HTMLDivElement>(null);

  const steps = useMemo(() => inOrder(router.data?.entries), [router.data]);
  const shapeEntry = useMemo(
    () => inOrder(shape.data?.entries)[0],
    [shape.data],
  );
  const plugins = registry.data?.entries ?? [];
  const byId = new Map(plugins.map((plugin) => [plugin.id, plugin]));
  const nameOf = (id: string) => byId.get(id)?.name ?? id;

  const loading =
    (router.isLoading && !router.data) ||
    (shape.isLoading && !shape.data) ||
    (registry.isLoading && !registry.data);
  if (loading) return <PathSkeleton />;
  const failed = [router, shape, registry].filter(
    (query) => query.isError && query.data === undefined,
  );
  if (failed.length > 0) {
    return (
      <Notice
        tone="danger"
        title="Could not load the defaults"
        action={
          <Button
            onClick={() => {
              for (const query of failed) void query.refetch();
            }}
          >
            Retry
          </Button>
        }
      >
        New principals still get them. Check the admin connection and try again.
      </Notice>
    );
  }

  const busy = insert.isPending || reorder.isPending || remove.isPending;
  const progress = insert.isPending
    ? 'Adding the filter'
    : remove.isPending
      ? 'Removing the filter'
      : reorder.isPending
        ? 'Moving the filter'
        : replaceShape.isPending
          ? 'Changing the shape'
          : '';

  const addFilter = (plugin: PluginEntry) => {
    if (busy) return;
    insert.mutate(
      { slot: 'router', wasm_registry_id: plugin.id, position: 'last' },
      {
        onSuccess: (created) =>
          undoToast({
            message: `New principals now start with ${plugin.name}.`,
            onUndo: () =>
              remove.mutate({ id: created.id, revision: created.revision }),
          }),
      },
    );
  };

  const moveStep = (index: number, direction: -1 | 1) => {
    const entry = steps[index];
    const other = steps[index + direction];
    if (busy || !entry || !other) return;
    const next = [...steps];
    next[index] = other;
    next[index + direction] = entry;
    reorder.mutate(reorderBody(next), {
      onSuccess: (saved) =>
        undoToast({
          message: `Moved ${nameOf(entry.wasm_registry_id)} to step ${index + direction + 1}.`,
          onUndo: () => {
            const byEntryId = new Map(
              saved.entries.map((item) => [item.id, item]),
            );
            reorder.mutate(
              reorderBody(steps.map((item) => byEntryId.get(item.id) ?? item)),
            );
          },
        }),
    });
  };

  const removeStep = (index: number) => {
    const entry = steps[index];
    if (busy || !entry) return;
    const before = steps[index + 1]?.id;
    const after = steps[index - 1]?.id;
    remove.mutate(
      { id: entry.id, revision: entry.revision },
      {
        onSuccess: () => {
          pathRef.current?.focus({ preventScroll: true });
          undoToast({
            message: `Removed ${nameOf(entry.wasm_registry_id)}. New principals start without it.`,
            onUndo: () =>
              insert.mutate({
                slot: 'router',
                wasm_registry_id: entry.wasm_registry_id,
                config: entry.config,
                position: before ? { before } : after ? { after } : 'first',
              }),
          });
        },
      },
    );
  };

  const writeShape = async (
    pluginId: string | null,
    current: DefaultPluginChainEntry | null | undefined,
    config?: unknown,
  ) => {
    setSavingShape(pluginId);
    try {
      const { entry } = await replaceShape.mutateAsync({
        expected_entry_id: current?.id ?? null,
        expected_revision: current?.revision ?? null,
        wasm_registry_id: pluginId,
        ...(config === undefined ? {} : { config }),
      });
      return { entry };
    } catch (error) {
      toast.error(
        `The default shape was not changed. ${error instanceof Error ? error.message : ''}`.trim(),
      );
      return null;
    } finally {
      setSavingShape(undefined);
    }
  };

  const chooseShape = async (pluginId: string | null) => {
    const previous = shapeEntry;
    if (pluginId === (previous?.wasm_registry_id ?? null)) return;
    const saved = await writeShape(pluginId, previous);
    if (!saved) return;
    undoToast({
      message: pluginId
        ? `New principals now use the shape ${nameOf(pluginId)}.`
        : 'New principals now start without a shape.',
      onUndo: () =>
        void writeShape(
          previous?.wasm_registry_id ?? null,
          saved.entry,
          previous?.config,
        ),
    });
  };

  return (
    <div className="flex max-w-[45rem] flex-col gap-6">
      <p className="text-body text-pretty text-text-muted">
        Copied to a principal when it is created, by hand or at first sign-in.
        Principals that already exist keep what they have.
        {canEdit ? null : ` ${NO_EDIT}`}
      </p>
      {/* Takes focus after a removal: the pressed button is gone by then. */}
      <div
        ref={pathRef}
        tabIndex={-1}
        className="rounded-xs outline-none"
        aria-busy={busy || undefined}
      >
        <ChainPath ariaLabel="How a new principal's request finds its upstream">
          <ChainNode label="Request">
            Every upstream the principal may use is a candidate.
          </ChainNode>
          {steps.map((entry, index) => {
            const plugin = byId.get(entry.wasm_registry_id);
            return (
              <ChainStep
                key={entry.id}
                plugin={plugin}
                name={nameOf(entry.wasm_registry_id)}
                position={index + 1}
                total={steps.length}
                busy={busy}
                removing={remove.variables?.id === entry.id && remove.isPending}
                disabledReason={canEdit ? undefined : NO_EDIT}
                onOpen={
                  onNavigateToPlugin && plugin
                    ? () => onNavigateToPlugin(plugin.id)
                    : undefined
                }
                onMove={(direction) => moveStep(index, direction)}
                onRemove={() => removeStep(index)}
              />
            );
          })}
          {canEdit ? (
            <ChainAdd>
              <AddFilterMenu
                plugins={plugins.filter((plugin) =>
                  supportsSlot(plugin, 'router'),
                )}
                usedIds={new Set(steps.map((entry) => entry.wasm_registry_id))}
                busy={busy}
                onAdd={addFilter}
              />
            </ChainAdd>
          ) : steps.length === 0 ? (
            <ChainNode label="No filters">Every candidate goes on.</ChainNode>
          ) : null}
          <ChainNode label="Strategy: first available">
            Takes the first upstream that is left. Change it for one principal
            in its Policy.
          </ChainNode>
          <ChainNode label="Upstream">
            The request goes to the chosen provider account or API key.
          </ChainNode>
          <ChainNode last label="Shape">
            <p>One plugin may change what is sent and what comes back.</p>
            <div className="mt-2">
              <ShapeChoice
                plugins={plugins.filter((plugin) =>
                  supportsSlot(plugin, 'shape'),
                )}
                value={shapeEntry?.wasm_registry_id ?? null}
                pendingValue={savingShape}
                disabled={!canEdit || replaceShape.isPending}
                onChange={(id) => void chooseShape(id)}
              />
            </div>
          </ChainNode>
        </ChainPath>
      </div>
      <span role="status" className="sr-only">
        {progress}
      </span>
    </div>
  );
}

/** The defaults in one sentence, for forms that create a principal. */
export function DefaultPluginChainsSummary({
  editAction,
}: {
  editAction: ReactNode;
}) {
  const router = useDefaultPluginChain('router');
  const shape = useDefaultPluginChain('shape');
  const registry = usePluginRegistry();

  const loading = router.isLoading || shape.isLoading || registry.isLoading;
  const failed = [router, shape, registry].some(
    (query) => query.isError && query.data === undefined,
  );
  const byId = new Map(
    (registry.data?.entries ?? []).map((plugin) => [plugin.id, plugin]),
  );
  const filters = inOrder(router.data?.entries);
  const shapeEntry = inOrder(shape.data?.entries)[0];
  const name = (id: string) => (
    <span title={pluginSummary(byId.get(id))}>{byId.get(id)?.name ?? id}</span>
  );

  return (
    <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
      <div className="min-w-0 flex-1 basis-56">
        <div className="text-label text-text">Starts with these plugins</div>
        <div className="mt-0.5 text-body-sm text-text-muted wrap-anywhere">
          {loading ? (
            <Skeleton className="mt-1 h-4 w-48" />
          ) : failed ? (
            'The defaults could not be loaded. They still apply.'
          ) : (
            <>
              Router filters:{' '}
              {filters.length === 0
                ? 'none'
                : filters.map((entry, index) => (
                    <span key={entry.id}>
                      {index > 0 ? ', then ' : null}
                      {name(entry.wasm_registry_id)}
                    </span>
                  ))}
              . Shape: {shapeEntry ? name(shapeEntry.wasm_registry_id) : 'none'}
              .
            </>
          )}
        </div>
      </div>
      <div className="shrink-0">{editAction}</div>
    </div>
  );
}
