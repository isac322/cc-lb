import { Link } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useProviderScope } from '../../../lib/previewControls';
import {
  type PluginEntry,
  type Principal,
  usePluginChain,
  usePluginRegistry,
  usePrincipalWritePending,
  useRouterTerminalStrategy,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
import {
  AddFilterMenu,
  ChainAdd,
  ChainNode,
  ChainPath,
  ChainStep,
  ChoiceRows,
  ShapeChoice,
} from '../../plugins/slots/ChainPath';
import { supportsSlot } from '../../plugins/slots/model';
import { useSteadyMoves } from '../../plugins/slots/useSteadyMoves';
import { HelpIcon } from '../../ui/HelpIcon';
import { LoadFailure } from '../../ui/LoadFailure';
import {
  Button,
  Drawer,
  Notice,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../../ui/primitives';
import { ConflictNotice, DraftFooter, SaveFailure } from '../draft';
import { useSingleWrite } from '../page/accessMutations';
import {
  byOrder,
  changesOf,
  configText,
  draftOf,
  isSubscriptionsFirst,
  PREFERENCE_TEXT,
  type RouterPreference,
  type RoutingDraft,
  type RoutingSnapshot,
  rebaseSteps,
  STRATEGY_OPTIONS,
  sameSnapshot,
} from './model';
import { PluginDetailDrawer } from './PluginDetailDrawer';
import { RoutingConflict, readRouting, useSaveRouting } from './useSaveRouting';

const NO_PLUGINS: readonly PluginEntry[] = [];

interface Editing {
  readonly base: RoutingSnapshot;
  readonly draft: RoutingDraft;
}

/** How this principal's requests find an upstream, edited as one draft. */
export function RoutingDrawer({
  principal,
  preference,
  open,
  startAt = 'picks',
  onOpenChange,
}: {
  principal: Principal;
  preference: RouterPreference;
  open: boolean;
  /** The part that was asked for; it is in view and has focus on opening. */
  startAt?: 'picks' | 'changes';
  onOpenChange: (open: boolean) => void;
}) {
  const can = useOrdinaryPermission();
  const canChain = can('plugin_chains:update');
  const canStrategy = can('principals:update');
  const { providers: scopedProviders } = useProviderScope();
  const router = usePluginChain(principal.id, 'router');
  const shape = usePluginChain(principal.id, 'shape');
  const terminal = useRouterTerminalStrategy(principal.id);
  const registry = usePluginRegistry();
  const plugins = registry.data?.entries ?? NO_PLUGINS;
  const save = useSaveRouting();
  const once = useSingleWrite(principal.id);
  const saving = save.isPending;
  const writing = usePrincipalWritePending(principal.id) > 0;
  const busy = saving || writing;

  const [editing, setEditing] = useState<Editing | null>(null);
  const [latest, setLatest] = useState<RoutingSnapshot | null>(null);
  const [clashes, setClashes] = useState<string[]>([]);
  const [failure, setFailure] = useState<{
    title: string;
    text: string;
  } | null>(null);
  const [detailId, setDetailId] = useState<string | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const stepId = useRef(0);
  const changesRef = useRef<HTMLDivElement>(null);
  const steadyMoves = useSteadyMoves();

  const denied = [router, shape].some((query) =>
    isPermissionDenied(query.error),
  );
  const settled =
    terminal.data !== undefined &&
    !registry.isLoading &&
    (denied || (router.data !== undefined && shape.data !== undefined));
  const failed = settled
    ? undefined
    : [router, shape, terminal].find(
        (query) => query.isError && !isPermissionDenied(query.error),
      );

  // One opening is one draft: later refetches must not replace it.
  useEffect(() => {
    if (!open) {
      setEditing(null);
      return;
    }
    if (editing || !settled || !terminal.data) return;
    const base: RoutingSnapshot = {
      router: denied ? null : (router.data?.entries ?? []),
      shape: denied ? null : (shape.data?.entries ?? []),
      strategy: terminal.data.strategy,
    };
    setEditing({ base, draft: draftOf(base) });
    setLatest(null);
    setClashes([]);
    setFailure(null);
  }, [open, editing, settled, denied, router.data, shape.data, terminal.data]);

  const ready = editing !== null;
  useEffect(() => {
    if (!ready || startAt !== 'changes') return;
    const part = changesRef.current;
    part?.scrollIntoView?.({ block: 'center' });
    (
      part?.querySelector<HTMLElement>('[role="radio"][tabindex="0"]') ??
      part?.querySelector<HTMLElement>('[role="radio"]')
    )?.focus({ preventScroll: true });
  }, [ready, startAt]);

  const changes = editing ? changesOf(editing.base, editing.draft) : null;
  const dirty = Boolean(
    open && changes && (changes.steps || changes.strategy || changes.shape),
  );
  const guard = useDirtyGuard({ dirty });
  const close = () => {
    if (saving) return;
    guard.guardClose(() => onOpenChange(false));
  };
  useOverlayHistory(open, close);
  useOverlayHistory(open && detailId !== null, () => setDetailId(null));
  const patch = (next: Partial<RoutingDraft>) =>
    setEditing(
      (current) =>
        current && { ...current, draft: { ...current.draft, ...next } },
    );

  const restart = (base: RoutingSnapshot) => {
    setEditing({ base, draft: draftOf(base) });
    setLatest(null);
    setClashes([]);
    setFailure(null);
  };

  const submit = () => {
    if (!editing || busy || latest) return;
    setFailure(null);
    once(() => write(editing));
  };
  const write = (editing: Editing) =>
    save.mutate(
      { id: principal.id, ...editing },
      {
        onSuccess: () => {
          toast.success(`Routing saved for ${principal.name}`);
          guard.release();
          onOpenChange(false);
        },
        onError: async (error) => {
          if (error instanceof RoutingConflict) {
            setLatest(error.latest);
            return;
          }
          // Several writes make one save: show what is stored now and keep
          // the rest of the draft on top of it.
          const now = await readRouting(principal.id, editing.base).catch(
            () => null,
          );
          if (!now) {
            setFailure({
              title: 'Routing may be only partly saved',
              text: `${error.message}. The current state could not be read. Save again to finish.`,
            });
            return;
          }
          const partly = !sameSnapshot(now, editing.base);
          setEditing({
            base: now,
            draft: {
              ...editing.draft,
              steps: rebaseSteps(editing.draft.steps, now.router ?? []),
            },
          });
          setFailure(
            partly
              ? {
                  title: 'Routing was only partly saved',
                  text: `${error.message}. Save again to finish the rest.`,
                }
              : {
                  title: 'Routing was not saved',
                  text: `${error.message}. Nothing was changed.`,
                },
          );
        },
      },
    );

  const keepMine = () => {
    if (!editing || !latest || !changes) return;
    const theirs = changesOf(latest, draftOf(editing.base));
    const fresh = draftOf(latest);
    const { draft } = editing;
    setEditing({
      base: latest,
      draft: {
        steps: changes.steps
          ? rebaseSteps(draft.steps, latest.router ?? [])
          : fresh.steps,
        strategy: changes.strategy ? draft.strategy : fresh.strategy,
        shape: changes.shape ? draft.shape : fresh.shape,
      },
    });
    setClashes(
      [
        changes.steps && theirs.steps && 'the filters',
        changes.strategy && theirs.strategy && 'the final choice',
        changes.shape && theirs.shape && 'the request changes',
      ].filter((item): item is string => Boolean(item)),
    );
    setLatest(null);
  };

  const addStep = (plugin: PluginEntry, first = false) => {
    if (!editing) return;
    const { base, draft } = editing;
    // A step removed in this draft comes back with its saved settings.
    const saved = byOrder(base.router ?? []).find(
      (entry) =>
        entry.wasm_registry_id === plugin.id &&
        !draft.steps.some((step) => step.entryId === entry.id),
    );
    stepId.current += 1;
    const step = {
      key: saved?.id ?? `new-${stepId.current}`,
      entryId: saved?.id ?? null,
      pluginId: plugin.id,
    };
    patch({ steps: first ? [step, ...draft.steps] : [...draft.steps, step] });
  };
  const moveStep = (index: number, direction: -1 | 1) => {
    if (!editing) return;
    const steps = [...editing.draft.steps];
    const [step] = steps.splice(index, 1);
    steps.splice(index + direction, 0, step);
    patch({ steps });
  };
  const removeStep = (index: number) => {
    if (!editing) return;
    patch({ steps: editing.draft.steps.filter((_, i) => i !== index) });
    // Focus the step that took its place, else "Add a filter".
    requestAnimationFrame(() => {
      const next =
        bodyRef.current?.querySelectorAll<HTMLElement>(
          'button[aria-label^="Remove "]',
        )[index] ??
        bodyRef.current?.querySelector<HTMLElement>(
          'button[aria-label="Add a filter"]',
        );
      next?.focus();
    });
  };

  const pluginOf = (id: string) => plugins.find((plugin) => plugin.id === id);
  const draft = editing?.draft;
  const subscriptionsFirst = plugins.find(isSubscriptionsFirst);
  const preferenceText =
    preference === 'hidden' ? null : PREFERENCE_TEXT[preference];
  const preferenceHelp = preferenceText ? (
    <HelpIcon
      label={`${preferenceText.action} info`}
      text={preferenceText.help}
    />
  ) : null;
  const suggestPreference =
    preferenceText &&
    canChain &&
    subscriptionsFirst &&
    draft &&
    !draft.steps.some((step) => step.pluginId === subscriptionsFirst.id);
  const lostSettings =
    editing && draft
      ? [
          ...(editing.base.router ?? []).filter(
            (entry) => !draft.steps.some((step) => step.entryId === entry.id),
          ),
          ...(changes?.shape ? (editing.base.shape ?? []) : []),
        ].flatMap((entry) => {
          const config = configText(entry.config);
          return config
            ? [
                {
                  id: entry.id,
                  name:
                    pluginOf(entry.wasm_registry_id)?.name ??
                    entry.wasm_registry_id,
                  config,
                },
              ]
            : [];
        })
      : [];
  const locked = busy || latest !== null;
  const chainReason = canChain
    ? undefined
    : 'You need permission to change the filters and request changes.';

  return (
    <>
      <Drawer
        open={open}
        onOpenChange={(next) => (next ? onOpenChange(true) : close())}
        width="lg"
        title="Routing"
        description={principal.name}
        footer={
          <DraftFooter
            dirty={dirty}
            saving={saving}
            disabled={locked}
            onCancel={() => onOpenChange(false)}
            onSave={submit}
          />
        }
      >
        <div
          ref={bodyRef}
          className="flex flex-col gap-6 px-4 py-5"
          data-testid="principal-policy-drawer"
        >
          {failed ? (
            <LoadFailure
              what="routing"
              error={failed.error}
              onRetry={() => {
                for (const query of [router, shape, terminal]) {
                  if (query.isError) void query.refetch();
                }
              }}
            />
          ) : !editing || !draft ? (
            <div aria-busy="true" className="flex flex-col gap-6">
              <span className="sr-only" role="status">
                Loading routing
              </span>
              <Skeleton className="h-5 w-4/5" />
              {[0, 1, 2].map((row) => (
                <div key={row} className="flex flex-col gap-2 pl-8">
                  <Skeleton className="h-4 w-40" />
                  <Skeleton className="h-4 w-full" />
                </div>
              ))}
            </div>
          ) : (
            <>
              {latest ? (
                <ConflictNotice
                  subject={`Routing of ${principal.name}`}
                  ready
                  onKeep={keepMine}
                  onDiscard={() => restart(latest)}
                />
              ) : null}
              {failure ? (
                <SaveFailure title={failure.title}>{failure.text}</SaveFailure>
              ) : null}
              {clashes.length > 0 ? (
                <Notice tone="warning" title="Changed on both sides">
                  Your version of {clashes.join(' and ')} replaces the newer one
                  when you save.
                </Notice>
              ) : null}

              {scopedProviders !== undefined ? (
                <p className="max-w-[65ch] text-body-sm text-text-muted">
                  These steps run for every provider.
                </p>
              ) : null}
              {chainReason && !denied ? (
                <p className="text-body-sm text-text-muted">{chainReason}</p>
              ) : null}

              <div onClickCapture={steadyMoves}>
                <ChainPath
                  ariaLabel={`Path of a request from ${principal.name}`}
                >
                  <ChainNode label="Request arrives">
                    {denied
                      ? 'You need permission to see the filters and request changes.'
                      : null}
                  </ChainNode>
                  {draft.steps.map((step, index) => {
                    const plugin = pluginOf(step.pluginId);
                    return (
                      <ChainStep
                        key={step.key}
                        plugin={plugin}
                        name={plugin?.name ?? step.pluginId}
                        position={index + 1}
                        total={draft.steps.length}
                        busy={locked}
                        disabledReason={chainReason}
                        onMove={(direction) => moveStep(index, direction)}
                        onRemove={() => removeStep(index)}
                        onOpen={() => setDetailId(step.pluginId)}
                        help={
                          isSubscriptionsFirst(plugin) ? preferenceHelp : null
                        }
                      />
                    );
                  })}
                  {canChain && !denied ? (
                    <ChainAdd>
                      <div className="flex flex-wrap items-center">
                        <AddFilterMenu
                          plugins={plugins.filter((plugin) =>
                            supportsSlot(plugin, 'router'),
                          )}
                          usedIds={
                            new Set(draft.steps.map((step) => step.pluginId))
                          }
                          onAdd={(plugin) => addStep(plugin)}
                          busy={locked}
                        />
                        {suggestPreference ? (
                          <span className="inline-flex items-center">
                            <Button
                              variant="ghost"
                              disabled={locked}
                              onClick={() => {
                                addStep(subscriptionsFirst, true);
                                // The button goes away; focus the step it added.
                                requestAnimationFrame(() =>
                                  bodyRef.current
                                    ?.querySelector<HTMLElement>(
                                      `[data-plugin-id="${CSS.escape(subscriptionsFirst.id)}"]`,
                                    )
                                    ?.focus(),
                                );
                              }}
                            >
                              {preferenceText.action}
                            </Button>
                            {preferenceHelp}
                          </span>
                        ) : null}
                      </div>
                    </ChainAdd>
                  ) : null}
                  <ChainNode
                    label="If several upstreams are left, pick"
                    last={denied}
                  >
                    <div className="pt-1">
                      <ChoiceRows
                        ariaLabel="If several upstreams are left, pick"
                        options={
                          STRATEGY_OPTIONS.some(
                            (option) => option.value === draft.strategy,
                          )
                            ? STRATEGY_OPTIONS
                            : [
                                ...STRATEGY_OPTIONS,
                                { value: draft.strategy, name: draft.strategy },
                              ]
                        }
                        value={draft.strategy}
                        onChange={(strategy) => patch({ strategy })}
                        disabled={!canStrategy || locked}
                      />
                      {canStrategy ? null : (
                        <p className="mt-1 text-body-sm">
                          You need permission to change principals.
                        </p>
                      )}
                    </div>
                  </ChainNode>
                  {denied ? null : (
                    <ChainNode
                      label="Before it is sent, change the request"
                      last
                    >
                      {(editing.base.shape?.length ?? 0) > 1 ? (
                        <p className="mt-1 text-body-sm text-warn-text">
                          {editing.base.shape?.length} plugins are set, only one
                          can be. Choosing another clears them.
                        </p>
                      ) : null}
                      <div ref={changesRef} className="pt-1">
                        <ShapeChoice
                          plugins={plugins.filter((plugin) =>
                            supportsSlot(plugin, 'shape'),
                          )}
                          value={draft.shape}
                          onChange={(next) => patch({ shape: next })}
                          disabled={!canChain || locked}
                        />
                      </div>
                    </ChainNode>
                  )}
                </ChainPath>
              </div>

              {lostSettings.length > 0 ? (
                <Notice
                  tone="warning"
                  title="Saving also deletes these plugin settings"
                >
                  <ul className="flex flex-col gap-1">
                    {lostSettings.map(({ id, name, config }) => (
                      <li key={id} className="[overflow-wrap:anywhere]">
                        {name}:{' '}
                        <code className="font-mono text-data text-text">
                          {config}
                        </code>
                      </li>
                    ))}
                  </ul>
                </Notice>
              ) : null}

              <div className="flex flex-wrap gap-x-6 gap-y-1 border-t border-subtle pt-4">
                <Link
                  to="/plugins"
                  search={{ plugin: undefined, action: undefined }}
                  className={SECTION_LINK_CLASS}
                >
                  Manage plugins
                </Link>
                <Link
                  to="/plugins"
                  search={{
                    tab: 'defaults',
                    plugin: undefined,
                    action: undefined,
                  }}
                  className={SECTION_LINK_CLASS}
                >
                  Defaults for new principals
                </Link>
              </div>
            </>
          )}
        </div>
      </Drawer>
      <PluginDetailDrawer
        plugin={detailId ? (pluginOf(detailId) ?? null) : null}
        open={detailId !== null}
        onOpenChange={(next) => {
          if (!next) setDetailId(null);
        }}
      />
      <DirtyGuardDialog
        guard={guard}
        subject={`the routing of ${principal.name}`}
      />
    </>
  );
}
