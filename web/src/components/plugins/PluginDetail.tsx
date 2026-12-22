import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { Copy, ScrollText, Trash2 } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { auditLink } from '../../lib/links';
import { formatAbsolute } from '../../lib/locale';
import { useNumbers } from '../../lib/numbers';
import { PROVIDER_LABELS, type ProviderFamily } from '../../lib/providers';
import {
  type PluginEntry,
  type PluginReference,
  useDefaultPluginChain,
  useDeleteDefaultChainEntry,
  useInsertDefaultChainEntry,
  usePatchPlugin,
  usePluginReferences,
} from '../../lib/queries';
import { useCopyButton } from '../../lib/useCopyButton';
import { CopyField } from '../kit/CopyField';
import { InspectorGroup } from '../kit/Inspector';
import { OverflowMenu } from '../kit/OverflowMenu';
import { undoToast } from '../kit/undoToast';
import { ValueRow } from '../kit/ValueRow';
import { PermissionState } from '../ui/PermissionState';
import {
  Button,
  buttonClassName,
  cx,
  INPUT_CLASS,
  Notice,
  Section,
  Skeleton,
} from '../ui/primitives';
import { usePluginDeletePermission, usesText } from './PluginCatalog';
import { PluginDeleteDialog } from './PluginDeleteDialog';
import { pluginSummary, SLOTS, slotName, supportsSlot } from './slots/model';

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
      <dd className="min-w-0 max-w-[70ch] text-body text-text wrap-anywhere">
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
            : 'Not stated by the plugin'}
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

function ReferenceRow({ reference }: { reference: PluginReference }) {
  const link =
    'relative min-w-0 rounded-xs font-medium text-text underline decoration-subtle-strong underline-offset-4 wrap-anywhere after:absolute after:inset-x-0 after:-inset-y-3 hover:decoration-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';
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
          `Principal, as ${slotName(reference.slot)}`,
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
            `Copied to each new principal, as ${slotName(reference.slot)}`,
          ]
        : [
            <Link
              key="link"
              to="/upstreams"
              search={{ selectedId: reference.upstream_id }}
              className={link}
            >
              {reference.upstream_name ?? reference.upstream_id}
            </Link>,
            'Upstream, for its warm-up requests',
          ];
  return (
    <li className="flex min-h-12 flex-wrap items-center justify-between gap-x-6 gap-y-0.5 border-b border-row py-2.5 text-body">
      {name}
      <span className="text-text-muted">{detail}</span>
    </li>
  );
}

function WhereUsed({
  references: refs,
}: {
  references: ReturnType<typeof usePluginReferences>;
}) {
  const [showAll, setShowAll] = useState(false);
  const all = refs.data?.references;
  let body: ReactNode;
  if (isPermissionDenied(refs.error)) {
    body = <PermissionState headingLevel={3} />;
  } else if (!all) {
    body = refs.isError ? (
      <Notice
        tone="danger"
        title="Could not load where it is used"
        action={
          <Button loading={refs.isFetching} onClick={() => void refs.refetch()}>
            Retry
          </Button>
        }
      >
        The plugin keeps running where it was added.
      </Notice>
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
          <Notice
            tone="warning"
            title="Could not refresh this list"
            action={
              <Button
                loading={refs.isFetching}
                onClick={() => void refs.refetch()}
              >
                Retry
              </Button>
            }
          >
            These are the uses that loaded last.
          </Notice>
        ) : null}
        {all.length === 0 ? (
          <p className="text-body text-text-muted">
            Nothing uses it, so it changes no requests.
          </p>
        ) : (
          <ul className="border-t border-row">
            {(showAll ? all : all.slice(0, USES_SHOWN)).map((reference) => (
              <ReferenceRow
                key={`${reference.kind}:${reference.chain_entry_id ?? reference.upstream_id ?? ''}:${reference.principal_id ?? ''}:${reference.slot ?? ''}`}
                reference={reference}
              />
            ))}
          </ul>
        )}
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
  const principals = all?.filter((ref) => ref.kind === 'plugin_chain').length;
  return (
    <Section
      title="Where it is used"
      subtitle={
        principals
          ? `${principals} ${principals === 1 ? 'principal' : 'principals'}${all && all.length > principals ? `, ${all.length - principals} other` : ''}`
          : undefined
      }
    >
      {body}
    </Section>
  );
}

function UseRow({
  title,
  description,
  action,
}: {
  title: string;
  description: string;
  action: ReactNode;
}) {
  return (
    <li className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 border-b border-row py-3">
      <div className="min-w-0 flex-1 basis-60">
        <div className="text-body font-medium text-text">{title}</div>
        <div className="mt-0.5 max-w-[65ch] text-body text-text-muted">
          {description}
        </div>
      </div>
      {action}
    </li>
  );
}

const LINK_BUTTON = cx(buttonClassName('secondary'), 'no-underline');

function UseIt({ plugin }: { plugin: PluginEntry }) {
  const isRouter = supportsSlot(plugin, 'router');
  const isShape = supportsSlot(plugin, 'shape');
  const defaults = useDefaultPluginChain('router');
  const insert = useInsertDefaultChainEntry();
  const remove = useDeleteDefaultChainEntry();
  if (!isRouter && !isShape) return null;
  const inDefaults = defaults.data?.entries.some(
    (entry) => entry.wasm_registry_id === plugin.id,
  );
  const addToDefaults = () =>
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
  const openDefaults = (
    <Link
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
          description="Open the principal, then Policy, and change how it picks an upstream."
          action={
            <Link to="/principals" className={LINK_BUTTON}>
              Choose a principal
            </Link>
          }
        />
        <UseRow
          title="For every new principal"
          description={
            isRouter && inDefaults
              ? 'It is already one of the defaults. Existing principals are not changed.'
              : 'Adds it to the defaults. Existing principals are not changed.'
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
        {isShape ? (
          <UseRow
            title="For warm-up requests"
            description="Changes the small request that starts a limit window. Set it in the Setup of an upstream."
            action={
              <Link to="/upstreams" className={LINK_BUTTON}>
                Choose an upstream
              </Link>
            }
          />
        ) : null}
      </ul>
    </Section>
  );
}

function LabelRow({ plugin }: { plugin: PluginEntry }) {
  const patch = usePatchPlugin();
  const [draft, setDraft] = useState<string | null>(null);
  const save = () =>
    patch.mutate(
      {
        id: plugin.id,
        label: draft?.trim() || null,
        revision: plugin.revision,
      },
      {
        onSuccess: () => {
          toast.success('Label saved');
          setDraft(null);
        },
      },
    );
  return (
    <ValueRow
      label="Label"
      value={plugin.label ?? <span className="text-text-faint">No label</span>}
      editLabel="Edit label"
      onEdit={() => setDraft(plugin.label ?? '')}
      help="A short note for your team, shown beside the name in the library."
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
              if (event.key === 'Escape' && !patch.isPending) setDraft(null);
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
              disabled={(draft.trim() || null) === (plugin.label ?? null)}
            >
              Save
            </Button>
            <Button disabled={patch.isPending} onClick={() => setDraft(null)}>
              Cancel
            </Button>
          </form>
        )
      }
    />
  );
}

function Technical({ plugin }: { plugin: PluginEntry }) {
  const can = useOrdinaryPermission();
  const { context, bytesHuman, exact } = useNumbers();
  const hooks = Object.entries(plugin.hook_metadata ?? {});
  const shipped = plugin.is_builtin && plugin.size_bytes === 0;
  const added = new Date(plugin.uploaded_at_unix_secs * 1000);
  return (
    <Section title="File and technical details">
      <div className="flex flex-col gap-6">
        <div className="border-t border-row">
          {!plugin.is_builtin && can('plugins:update') ? (
            <LabelRow plugin={plugin} />
          ) : null}
          <dl>
            <Row label="Version">{plugin.version ?? 'Not stated'}</Row>
            <Row label="Added">
              {shipped
                ? 'Comes with cc-lb'
                : formatAbsolute(added, context.locale, context.timeZone)}
            </Row>
            <Row label="Size">
              {shipped ? (
                'Comes with cc-lb'
              ) : (
                <>
                  {bytesHuman(plugin.size_bytes)}{' '}
                  <span className="text-text-faint">
                    {exact(plugin.size_bytes)} bytes
                  </span>
                </>
              )}
            </Row>
            <Row label="File name">
              <span className="font-mono text-data">
                {plugin.original_filename}
              </span>
            </Row>
            <Row label="Runs as">
              {plugin.supported_slots?.length
                ? plugin.supported_slots
                    .map(
                      (slot) =>
                        SLOTS.find((entry) => entry.id === slot)?.label ?? slot,
                    )
                    .join(', ')
                : 'Unknown'}
            </Row>
            <Row label="Revision">{exact(plugin.revision)}</Row>
          </dl>
        </div>
        <div className="grid gap-4 md:grid-cols-2">
          <CopyField label="SHA-256" value={plugin.sha256_hex} />
          <CopyField label="Plugin ID" value={plugin.id} />
        </div>
        {hooks.length > 0 ? (
          <div className="border-t border-row">
            <InspectorGroup
              title="Hooks"
              summary={`${hooks.length} ${hooks.length === 1 ? 'function' : 'functions'} that cc-lb calls`}
            >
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
                    {hook.description ? (
                      <p className="mt-0.5 max-w-[70ch] text-body text-text-muted">
                        {hook.description}
                      </p>
                    ) : null}
                    {hook.usage && hook.usage !== plugin.usage ? (
                      <p className="mt-0.5 max-w-[70ch] text-body text-text-muted">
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
  onBack,
}: {
  plugin: PluginEntry;
  onBack: () => void;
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
        <div className="flex items-start justify-between gap-4">
          <div className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1">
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
              {
                id: 'copy-sha',
                label: 'Copy SHA-256',
                icon: <Copy aria-hidden="true" />,
                onSelect: () => void copy(plugin.sha256_hex, 'SHA-256'),
              },
              {
                id: 'audit',
                label: 'View in Audit',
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
        <p className="mt-1.5 max-w-[75ch] text-body text-pretty text-text-muted">
          {pluginSummary(plugin)}{' '}
          <span className="text-text">
            {plugin.refcount > 0
              ? `Used in ${usesText(plugin.refcount)}.`
              : 'Not used anywhere.'}
          </span>
        </p>
      </header>
      <WhatItDoes plugin={plugin} />
      <WhereUsed key={plugin.id} references={refs} />
      {can('plugin_chains:update') ? <UseIt plugin={plugin} /> : null}
      <Technical plugin={plugin} />
      <PluginDeleteDialog
        plugin={deleting ? plugin : null}
        onClose={() => setDeleting(false)}
        onDeleted={onBack}
      />
    </>
  );
}
