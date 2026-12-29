import { useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ChevronDown, Copy, ScrollText, Trash2 } from 'lucide-react';
import {
  type ReactNode,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { auditLink } from '../../lib/links';
import { useNumbers } from '../../lib/numbers';
import {
  capabilitiesOf,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
} from '../../lib/providers';
import {
  type PluginEntry,
  type PluginReference,
  qk,
  type Upstream,
  useDefaultPluginChain,
  useDeleteDefaultChainEntry,
  useInsertDefaultChainEntry,
  usePatchPlugin,
  usePluginReferences,
  useUpstreams,
} from '../../lib/queries';
import { useCopyButton } from '../../lib/useCopyButton';
import { CopyField } from '../kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { InspectorGroup } from '../kit/Inspector';
import { OverflowMenu } from '../kit/OverflowMenu';
import { undoToast } from '../kit/undoToast';
import { ValueRow } from '../kit/ValueRow';
import { OpenSearchContext } from '../layout/RouteStates';
import { LoadFailure } from '../ui/LoadFailure';
import { Menu, MenuContent, MenuItem, MenuTrigger } from '../ui/Menu';
import { PermissionState } from '../ui/PermissionState';
import {
  Button,
  buttonClassName,
  cx,
  INPUT_CLASS,
  SECTION_LINK_CLASS,
  Section,
  Skeleton,
} from '../ui/primitives';
import { FILTERS_UNDO } from './DefaultPluginChainsEditor';
import { usePluginDeletePermission } from './PluginCatalog';
import { PluginDeleteDialog } from './PluginDeleteDialog';
import {
  isShipped,
  pluginSummary,
  SLOTS,
  slotName,
  sortReferences,
  supportsSlot,
  supportsWarmup,
} from './slots/model';

/** The uses shown before "Show all". */
const USES_SHOWN = 8;

const HOOK_SLOT: [RegExp, string][] = [
  [/^(cc_lb_)?filter(_|$)/, 'router filter'],
  [
    /^(cc_lb_)?(shape|transform_(response|sse_event|realtime_frame))(_|$)/,
    'shape',
  ],
];

function hookSlot(name: string): string {
  return HOOK_SLOT.find(([pattern]) => pattern.test(name))?.[1] ?? 'unknown';
}

function Row({ label, children }: { label: ReactNode; children: ReactNode }) {
  return (
    <div className="grid gap-x-4 gap-y-0.5 border-b border-row py-3 sm:grid-cols-[15rem_minmax(0,1fr)]">
      <dt className="text-body text-text-muted">{label}</dt>
      <dd className="min-w-0 max-w-[65ch] text-body text-text wrap-anywhere">
        {children}
      </dd>
    </div>
  );
}

function Rows({ children }: { children: ReactNode }) {
  return <dl className="border-t border-row">{children}</dl>;
}

function WhatItDoes({ plugin }: { plugin: PluginEntry }) {
  const meta = plugin.metadata;
  const providers = plugin.supported_providers ?? [];
  // The header already says the summary; show the full text only if it differs.
  const purpose = meta?.purpose ?? plugin.description;
  return (
    <Section title="What it does">
      <Rows>
        {purpose &&
        `${purpose}.` !== pluginSummary(plugin) &&
        purpose !== pluginSummary(plugin) ? (
          <Row label="In detail">{purpose}</Row>
        ) : null}
        {meta ? (
          <>
            <Row label="Keeps">{meta.keeps}</Row>
            <Row label="Drops">{meta.drops}</Row>
            <Row label="If nothing is left">{meta.empty_behavior}</Row>
          </>
        ) : null}
        {plugin.usage ? (
          <Row label="How to use it">
            <span className="whitespace-pre-wrap">{plugin.usage}</span>
          </Row>
        ) : null}
        <Row label="Providers">
          {providers.length > 0
            ? providers
                .map((provider) =>
                  Object.hasOwn(PROVIDER_LABELS, provider)
                    ? PROVIDER_LABELS[provider as ProviderFamily]
                    : provider,
                )
                .join(', ')
            : 'None in this cc-lb version. Rebuild the plugin for it and upload it again.'}
        </Row>
        {meta && meta.examples.length > 0 ? (
          <Row label={meta.examples.length === 1 ? 'Example' : 'Examples'}>
            <ul className="flex flex-col gap-1.5">
              {meta.examples.map((example) => (
                <li key={example}>{example}</li>
              ))}
            </ul>
          </Row>
        ) : null}
      </Rows>
    </Section>
  );
}

function ReferenceRow({
  reference,
  showSlot,
}: {
  reference: PluginReference;
  /** Only a plugin that can run as both kinds has to say which. */
  showSlot: boolean;
}) {
  const link = cx(SECTION_LINK_CLASS, 'min-w-0 wrap-anywhere');
  const [name, detail] =
    reference.kind === 'plugin_chain'
      ? [
          <Link
            key="link"
            to="/principals"
            search={{ selectedId: reference.principal_id }}
            className={link}
          >
            {reference.principal_name ?? reference.principal_id}
          </Link>,
          showSlot ? `Principal, as ${slotName(reference.slot)}` : 'Principal',
        ]
      : reference.kind === 'default_principal_plugin_chain'
        ? [
            <Link
              key="link"
              to="/plugins"
              search={{ plugin: undefined, action: undefined, tab: 'defaults' }}
              className={link}
            >
              Defaults for new principals
            </Link>,
            showSlot ? `As ${slotName(reference.slot)}` : null,
          ]
        : [
            <Link
              key="link"
              to="/upstreams"
              search={{ selectedId: reference.upstream_id, view: 'setup' }}
              className={link}
            >
              {reference.upstream_name ?? reference.upstream_id}
            </Link>,
            'Upstream, for its warm-up requests',
          ];
  return (
    <li className="flex min-h-12 flex-wrap items-center justify-between gap-x-6 gap-y-0.5 border-b border-row py-2.5 text-body">
      {name}
      {detail ? <span className="text-text-muted">{detail}</span> : null}
    </li>
  );
}

function WhereUsed({
  plugin,
  references: refs,
}: {
  plugin: PluginEntry;
  references: ReturnType<typeof usePluginReferences>;
}) {
  const [showAll, setShowAll] = useState(false);
  const references = refs.data?.references;
  const all = useMemo(
    () => references && sortReferences(references),
    [references],
  );
  // The header says when nothing uses it.
  if (all?.length === 0 && !refs.isError) return null;
  let body: ReactNode;
  if (isPermissionDenied(refs.error)) {
    body = <PermissionState headingLevel={3} />;
  } else if (!all) {
    body = refs.isError ? (
      <LoadFailure
        what="where it is used"
        error={refs.error}
        onRetry={refs.refetch}
        retrying={refs.isFetching}
      />
    ) : (
      <div aria-hidden="true" className="border-t border-row">
        {['w-40', 'w-56', 'w-48'].map((width) => (
          <div
            key={width}
            className="flex h-12 items-center border-b border-row"
          >
            <Skeleton className={cx('h-4', width)} />
          </div>
        ))}
      </div>
    );
  } else {
    body = (
      <>
        {refs.isError ? (
          <LoadFailure
            stale
            what="where it is used"
            error={refs.error}
            onRetry={refs.refetch}
            retrying={refs.isFetching}
          />
        ) : null}
        <ul className="border-t border-row">
          {(showAll ? all : all.slice(0, USES_SHOWN)).map((reference) => (
            <ReferenceRow
              key={`${reference.kind}:${reference.chain_entry_id ?? reference.upstream_id ?? ''}:${reference.principal_id ?? ''}:${reference.slot ?? ''}`}
              reference={reference}
              showSlot={(plugin.supported_slots?.length ?? 0) > 1}
            />
          ))}
        </ul>
        {all.length > USES_SHOWN ? (
          <Button
            variant="ghost"
            className="-ml-3 self-start"
            aria-expanded={showAll}
            onClick={() => setShowAll((shown) => !shown)}
          >
            {showAll ? 'Show fewer' : `Show all ${all.length}`}
          </Button>
        ) : null}
      </>
    );
  }
  return <Section title="Where it is used">{body}</Section>;
}

function UseRow({
  title,
  description,
  action,
}: {
  title: string;
  description?: string;
  action: ReactNode;
}) {
  return (
    <li className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 border-b border-row py-3">
      <div className="min-w-0 flex-1 basis-60">
        <div className="text-body font-medium text-text">{title}</div>
        {description ? (
          <div className="mt-0.5 max-w-[65ch] text-body text-text-muted">
            {description}
          </div>
        ) : null}
      </div>
      {action}
    </li>
  );
}

/** The upstreams whose warm-up requests this plugin can change. */
function WarmupUpstreams({ upstreams }: { upstreams: Upstream[] }) {
  return (
    <Menu>
      <MenuTrigger className={buttonClassName('secondary')}>
        Choose an upstream
        <ChevronDown aria-hidden="true" strokeWidth={1.75} className="size-4" />
      </MenuTrigger>
      <MenuContent
        align="end"
        sideOffset={6}
        collisionPadding={8}
        className="glass-strong z-50 max-h-[min(24rem,var(--available-height))] min-w-52 max-w-[min(20rem,calc(100vw-1rem))] overflow-y-auto rounded-md p-1 outline-none"
      >
        {upstreams.map(({ id, name }) => (
          <MenuItem
            key={id}
            value={id}
            label={name}
            render={
              <Link
                to="/upstreams"
                search={{ selectedId: id, view: 'setup' }}
              />
            }
            className="flex min-h-11 cursor-pointer items-center rounded-sm px-2.5 py-1.5 text-body text-text no-underline outline-none wrap-anywhere data-[highlighted]:bg-raise-2 lg:min-h-8"
          >
            {name}
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

const LINK_BUTTON = cx(buttonClassName('secondary'), 'no-underline');

function UseIt({ plugin }: { plugin: PluginEntry }) {
  const isRouter = supportsSlot(plugin, 'router');
  const isShape = supportsSlot(plugin, 'shape');
  const defaults = useDefaultPluginChain('router');
  const insert = useInsertDefaultChainEntry();
  const remove = useDeleteDefaultChainEntry();
  const openSearch = useContext(OpenSearchContext);
  const mayWarmUp = useOrdinaryPermission()('upstreams:update');
  const upstreams = useUpstreams().data?.upstreams;
  const inDefaults = defaults.data?.entries.some(
    (entry) => entry.wasm_registry_id === plugin.id,
  );
  // The pending state arrives a render late, so a double click would pass it.
  const adding = useRef(false);
  const defaultsLink = useRef<HTMLAnchorElement>(null);
  const [added, setAdded] = useState(false);
  useEffect(() => {
    if (!added || !inDefaults) return;
    setAdded(false);
    // The link took the place of the pressed button.
    const active = document.activeElement;
    if (!active || active === document.body) defaultsLink.current?.focus();
  }, [added, inDefaults]);
  if (!isRouter && !isShape) return null;
  const warmable = !mayWarmUp
    ? []
    : (upstreams ?? [])
        .filter(
          ({ kind }) =>
            capabilitiesOf(kind).warmup &&
            supportsWarmup(plugin, providerOf(kind)),
        )
        .sort((a, b) => a.name.localeCompare(b.name));
  const addToDefaults = () => {
    if (adding.current) return;
    adding.current = true;
    insert.mutate(
      { slot: 'router', wasm_registry_id: plugin.id, position: 'last' },
      {
        onSettled: () => {
          adding.current = false;
        },
        onSuccess: (created) => {
          setAdded(true);
          undoToast({
            key: FILTERS_UNDO,
            message: `${plugin.name} added`,
            onUndo: () =>
              remove.mutate({ id: created.id, revision: created.revision }),
          });
        },
      },
    );
  };
  const openDefaults = (
    <Link
      ref={defaultsLink}
      to="/plugins"
      search={{ plugin: undefined, action: undefined, tab: 'defaults' }}
      className={LINK_BUTTON}
    >
      Open defaults
    </Link>
  );
  return (
    <Section title="Use it">
      <ul className="border-t border-row">
        <UseRow
          title="For one principal"
          action={
            <Button onClick={() => openSearch?.('Edit routing of ')}>
              Choose a principal
            </Button>
          }
        />
        <UseRow
          title="For every new principal"
          description={
            isRouter && inDefaults
              ? undefined
              : 'Existing principals are not changed.'
          }
          action={
            isRouter && defaults.data && !inDefaults ? (
              <Button loading={insert.isPending} onClick={addToDefaults}>
                Add to defaults
              </Button>
            ) : (
              openDefaults
            )
          }
        />
        {warmable.length > 0 ? (
          <UseRow
            title="For warm-up requests"
            action={<WarmupUpstreams upstreams={warmable} />}
          />
        ) : null}
      </ul>
    </Section>
  );
}

function LabelRow({ plugin }: { plugin: PluginEntry }) {
  const patch = usePatchPlugin();
  const queryClient = useQueryClient();
  const [draft, setDraft] = useState<string | null>(null);
  const label = draft?.trim() || null;
  const dirty = draft !== null && label !== (plugin.label ?? null);
  const close = () => setDraft(null);
  const guard = useDirtyGuard({
    dirty,
    onDiscard: close,
    searchKeys: ['plugin', 'tab'],
  });
  const save = () => {
    if (!dirty || patch.isPending) return;
    patch.mutate(
      { id: plugin.id, label, revision: plugin.revision },
      {
        onSuccess: () => {
          toast.success('Label saved');
          close();
        },
        // "Try again" needs the revision that is current now.
        onError: () =>
          void queryClient.invalidateQueries({ queryKey: qk.pluginRegistry }),
      },
    );
  };
  return (
    <>
      <ValueRow
        label="Label"
        value={
          plugin.label ?? <span className="text-text-faint">No label</span>
        }
        editLabel="Edit label"
        onEdit={() => setDraft(plugin.label ?? '')}
        editor={
          draft === null ? null : (
            <form
              aria-busy={patch.isPending || undefined}
              data-testid="plugin-label-edit-form"
              className="flex flex-wrap gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                save();
              }}
              onKeyDown={(event) => {
                if (event.key === 'Escape' && !patch.isPending) {
                  // The question that opens now would take this key press too.
                  event.preventDefault();
                  guard.guardClose(close);
                }
              }}
            >
              <Input
                type="text"
                aria-label="Plugin label"
                value={draft}
                disabled={patch.isPending}
                onChange={(event) => setDraft(event.target.value)}
                className={cx(INPUT_CLASS, 'min-w-0 flex-1 basis-48')}
              />
              <Button
                type="submit"
                variant="primary"
                loading={patch.isPending}
                disabled={!dirty}
              >
                Save
              </Button>
              <Button disabled={patch.isPending} onClick={close}>
                Cancel
              </Button>
            </form>
          )
        }
      />
      <DirtyGuardDialog guard={guard} subject={`the label of ${plugin.name}`} />
    </>
  );
}

function Technical({ plugin }: { plugin: PluginEntry }) {
  const can = useOrdinaryPermission();
  const { bytesHuman, exact, exactMoment } = useNumbers();
  const hooks = Object.entries(plugin.hook_metadata ?? {});
  const shipped = isShipped(plugin);
  return (
    <Section title="File and technical details">
      <div className="flex flex-col gap-6">
        <div className="border-t border-row">
          {!plugin.is_builtin && can('plugins:update') ? (
            <LabelRow plugin={plugin} />
          ) : null}
          <dl>
            <Row label="Version">{plugin.version ?? 'Not stated'}</Row>
            {/* The header says when a plugin is built in. */}
            {shipped ? null : (
              <>
                <Row label="Added">
                  {exactMoment(plugin.uploaded_at_unix_secs)}
                </Row>
                <Row label="Size">{bytesHuman(plugin.size_bytes)}</Row>
              </>
            )}
            <Row label="File name">
              <span className="font-mono text-data">
                {plugin.original_filename}
              </span>
            </Row>
            <Row label="Revision">{exact(plugin.revision)}</Row>
          </dl>
        </div>
        <div className="grid gap-4 md:grid-cols-2">
          {shipped ? null : (
            <CopyField label="SHA-256" value={plugin.sha256_hex} />
          )}
          <CopyField label="Plugin ID" value={plugin.id} />
        </div>
        {hooks.length > 0 ? (
          <div className="border-t border-row">
            <InspectorGroup title="Hooks">
              <ul className="flex flex-col gap-4">
                {hooks.map(([name, hook]) => (
                  <li key={name}>
                    <div className="flex flex-wrap items-baseline gap-x-3">
                      <code className="font-mono text-data text-text wrap-anywhere">
                        {name}
                      </code>
                      <span className="text-body-sm text-text-faint">
                        {`${hookSlot(name)}, wire version ${hook.wire_version}${hook.mode === 'noop' ? ', does nothing' : ''}`}
                      </span>
                    </div>
                    {hook.description &&
                    hook.description !== plugin.description ? (
                      <p className="mt-0.5 max-w-[65ch] text-body text-text-muted">
                        {hook.description}
                      </p>
                    ) : null}
                    {hook.usage && hook.usage !== plugin.usage ? (
                      <p className="mt-0.5 max-w-[65ch] text-body text-text-muted">
                        {hook.usage}
                      </p>
                    ) : null}
                  </li>
                ))}
              </ul>
            </InspectorGroup>
          </div>
        ) : null}
      </div>
    </Section>
  );
}

/** One plugin: what it does, where it is used, use it, then the file. */
export function PluginDetail({
  plugin,
  onDeleted,
}: {
  plugin: PluginEntry;
  onDeleted: () => void;
}) {
  const can = useOrdinaryPermission();
  const refs = usePluginReferences(plugin.id);
  const deletePermission = usePluginDeletePermission()(plugin);
  const { copy } = useCopyButton();
  const [deleting, setDeleting] = useState(false);
  const titleRef = useRef<HTMLHeadingElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: opening another plugin moves focus to its title.
  useEffect(() => {
    titleRef.current?.focus({ preventScroll: true });
  }, [plugin.id]);
  const kinds = SLOTS.filter((slot) => supportsSlot(plugin, slot.id));

  return (
    <>
      <header>
        <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
          <div className="flex min-w-0 flex-1 basis-56 flex-wrap items-baseline gap-x-3 gap-y-1">
            <h2
              ref={titleRef}
              tabIndex={-1}
              className="rounded-xs text-title-page text-text outline-none wrap-anywhere focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              {plugin.name}
            </h2>
            <span className="text-body text-text-faint">
              {[
                kinds.map((slot) => slot.label).join(', ') || 'Purpose unknown',
                plugin.is_builtin ? 'built-in' : null,
              ]
                .filter(Boolean)
                .join(', ')}
            </span>
          </div>
          <OverflowMenu
            label={`More actions for ${plugin.name}`}
            items={[
              {
                id: 'copy-id',
                label: 'Copy plugin ID',
                icon: <Copy aria-hidden="true" />,
                onSelect: () => void copy(plugin.id, 'Plugin ID'),
              },
              ...(isShipped(plugin)
                ? []
                : [
                    {
                      id: 'copy-sha',
                      label: 'Copy SHA-256',
                      icon: <Copy aria-hidden="true" />,
                      onSelect: () => void copy(plugin.sha256_hex, 'SHA-256'),
                    },
                  ]),
              {
                id: 'audit',
                label: 'Open in Audit',
                icon: <ScrollText aria-hidden="true" />,
                to: auditLink({ kind: 'plugin', id: plugin.id }),
              },
              ...(deletePermission.shown
                ? [
                    {
                      id: 'delete',
                      label: 'Delete',
                      tone: 'danger' as const,
                      icon: <Trash2 aria-hidden="true" />,
                      disabledReason: deletePermission.reason,
                      onSelect: () => setDeleting(true),
                    },
                  ]
                : []),
            ]}
          />
        </div>
        <p className="mt-1.5 max-w-[65ch] text-body text-pretty text-text-muted">
          {pluginSummary(plugin)}
          {(refs.data?.references.length ?? plugin.refcount) === 0 ? (
            <span className="text-text"> Not used anywhere.</span>
          ) : null}
        </p>
      </header>
      <WhatItDoes plugin={plugin} />
      <WhereUsed key={plugin.id} plugin={plugin} references={refs} />
      {can('plugin_chains:update') ? <UseIt plugin={plugin} /> : null}
      <Technical plugin={plugin} />
      <PluginDeleteDialog
        plugin={deleting ? plugin : null}
        onClose={() => setDeleting(false)}
        onDeleted={onDeleted}
      />
    </>
  );
}
