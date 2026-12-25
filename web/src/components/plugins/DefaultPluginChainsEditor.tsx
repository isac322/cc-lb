import { type ReactNode, useMemo, useRef, useState } from 'react';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { reportFailure } from '../../lib/errors';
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
import { LoadFailure } from '../ui/LoadFailure';
import { cx, Skeleton } from '../ui/primitives';
import {
  AddFilterMenu,
  ChainAdd,
  ChainNode,
  ChainPath,
  ChainStep,
  ShapeChoice,
} from './slots/ChainPath';
import { pluginSummary, supportsSlot } from './slots/model';
import { useSteadyMoves } from './slots/useSteadyMoves';

/** Filters share their revisions, so only the last change can be undone. */
export const FILTERS_UNDO = 'plugin-defaults:router';
const SHAPE_UNDO = 'plugin-defaults:shape';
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
  const steadyMoves = useSteadyMoves();
  const pathRef = useRef<HTMLDivElement>(null);
  // One write at a time. The pending state arrives a render late, so a quick
  // second click would pass it.
  const writing = useRef(false);

  const steps = useMemo(() => inOrder(router.data?.entries), [router.data]);
  const shapeEntry = useMemo(
    () => inOrder(shape.data?.entries)[0],
    [shape.data],
  );
  const plugins = registry.data?.entries ?? [];
  const byId = new Map(plugins.map((plugin) => [plugin.id, plugin]));
  const nameOf = (id: string) => byId.get(id)?.name ?? id;

  // Without the library the path still shows, with IDs for names.
  const queries = isPermissionDenied(registry.error)
    ? [router, shape]
    : [router, shape, registry];
  const failed = queries.filter(
    (query) => query.isError && query.data === undefined,
  );
  if (failed.length > 0) {
    return (
      <LoadFailure
        what="the defaults"
        error={failed[0]?.error}
        onRetry={() => {
          for (const query of failed) void query.refetch();
        }}
      />
    );
  }

  // Also while offline: an empty path would claim there are no defaults.
  if (queries.some((query) => query.data === undefined)) {
    return <PathSkeleton />;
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

  const start = () => {
    if (busy || writing.current) return false;
    writing.current = true;
    return true;
  };
  const onSettled = () => {
    writing.current = false;
  };

  const addFilter = (plugin: PluginEntry) => {
    if (!start()) return;
    insert.mutate(
      { slot: 'router', wasm_registry_id: plugin.id, position: 'last' },
      {
        onSettled,
        onSuccess: (created) =>
          undoToast({
            key: FILTERS_UNDO,
            message: `${plugin.name} added`,
            onUndo: () =>
              remove.mutate({ id: created.id, revision: created.revision }),
          }),
      },
    );
  };

  const moveStep = (index: number, direction: -1 | 1) => {
    const entry = steps[index];
    const other = steps[index + direction];
    if (!entry || !other || !start()) return;
    const next = [...steps];
    next[index] = other;
    next[index + direction] = entry;
    reorder.mutate(reorderBody(next), {
      onSettled,
      onSuccess: (saved) =>
        undoToast({
          key: FILTERS_UNDO,
          message: `${nameOf(entry.wasm_registry_id)} is now step ${index + direction + 1}`,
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
    if (!entry || !start()) return;
    const before = steps[index + 1]?.id;
    const after = steps[index - 1]?.id;
    remove.mutate(
      { id: entry.id, revision: entry.revision },
      {
        onSettled,
        onSuccess: () => {
          pathRef.current?.focus({ preventScroll: true });
          undoToast({
            key: FILTERS_UNDO,
            message: `${nameOf(entry.wasm_registry_id)} removed`,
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
      reportFailure('The default shape was not changed', error);
      return null;
    } finally {
      setSavingShape(undefined);
    }
  };

  const chooseShape = async (pluginId: string | null) => {
    const previous = shapeEntry;
    if (pluginId === (previous?.wasm_registry_id ?? null) || !start()) return;
    const saved = await writeShape(pluginId, previous);
    onSettled();
    if (!saved) return;
    undoToast({
      key: SHAPE_UNDO,
      message: pluginId ? `${nameOf(pluginId)} set as shape` : 'Shape removed',
      onUndo: () =>
        void writeShape(
          previous?.wasm_registry_id ?? null,
          saved.entry,
          previous?.config,
        ),
    });
  };

  return (
    <div className="flex max-w-form flex-col gap-6">
      <p className="text-body text-pretty text-text-muted">
        Existing principals keep what they have.
        {canEdit ? null : ` ${NO_EDIT}`}
      </p>
      {/* Takes focus after a removal: the pressed button is gone by then. */}
      <div
        ref={pathRef}
        tabIndex={-1}
        className="rounded-xs outline-none"
        aria-busy={busy || undefined}
        onClickCapture={steadyMoves}
      >
        <ChainPath ariaLabel="How a new principal's request finds its upstream">
          <ChainNode label="Request arrives" />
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
            <ChainNode label="No filters" />
          ) : null}
          <ChainNode label="If several upstreams are left, pick">
            First available
          </ChainNode>
          <ChainNode last label="Before it is sent, change the request">
            <ShapeChoice
              plugins={plugins.filter((plugin) =>
                supportsSlot(plugin, 'shape'),
              )}
              value={shapeEntry?.wasm_registry_id ?? null}
              pendingValue={savingShape}
              disabled={!canEdit}
              onChange={(id) => void chooseShape(id)}
            />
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

  const queries = isPermissionDenied(registry.error)
    ? [router, shape]
    : [router, shape, registry];
  const failed = queries.some(
    (query) => query.isError && query.data === undefined,
  );
  const loading = queries.some((query) => query.data === undefined);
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
          {loading && !failed ? (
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
