import { Copy, Trash2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  type PluginEntry,
  usePluginReferences,
  usePluginRegistry,
} from '../../lib/queries';
import { useCopyButton } from '../../lib/useCopyButton';
import { OverflowMenu, type OverflowMenuItem } from '../kit/OverflowMenu';
import { PAGE_TITLE_ID } from '../layout/pageTitle';
import { LoadFailure } from '../ui/LoadFailure';
import { PermissionState } from '../ui/PermissionState';
import { Button, EmptyState, Section, Skeleton } from '../ui/primitives';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from '../ui/Table';
import { PluginDeleteDialog } from './PluginDeleteDialog';
import {
  isShipped,
  pluginSummary,
  SLOTS,
  supportsSlot,
  usesSummary,
} from './slots/model';

/** Who uses a plugin, or only how many uses when the list cannot be read. */
function UsedBy({ plugin }: { plugin: PluginEntry }) {
  const refs = usePluginReferences(plugin.refcount > 0 ? plugin.id : null);
  if (plugin.refcount === 0) {
    return <span className="text-text-faint">Nothing</span>;
  }
  if (refs.data) return usesSummary(refs.data.references);
  if (refs.isLoading) return <Skeleton as="span" className="block h-4 w-24" />;
  return `${plugin.refcount} ${plugin.refcount === 1 ? 'use' : 'uses'}`;
}

/** Whether this session may delete the plugin, and why not when it cannot. */
export function usePluginDeletePermission() {
  const can = useOrdinaryPermission();
  return (plugin: PluginEntry): { shown: boolean; reason?: string } => {
    if (plugin.is_builtin) {
      return { shown: true, reason: 'Built-in plugins cannot be deleted.' };
    }
    return {
      shown: can(
        plugin.refcount > 0 ? 'plugin_chains:update' : 'plugins:delete',
      ),
    };
  };
}

function PluginTable({
  label,
  plugins,
  onSelect,
  onDelete,
}: {
  label: string;
  plugins: readonly PluginEntry[];
  onSelect: (id: string) => void;
  onDelete: (plugin: PluginEntry) => void;
}) {
  const { copy } = useCopyButton();
  const deletePermission = usePluginDeletePermission();
  return (
    <Table aria-label={label} className="table-fixed">
      <colgroup>
        <col />
        <col className="w-[15rem] max-lg:w-[11rem] max-sm:w-0" />
        <col className="w-14 lg:w-11" />
      </colgroup>
      <TableHead sticky={false}>
        <tr>
          <TableHeadCell>Plugin</TableHeadCell>
          <TableHeadCell className="max-sm:hidden">Used by</TableHeadCell>
          <TableHeadCell>
            <span className="sr-only">Actions</span>
          </TableHeadCell>
        </tr>
      </TableHead>
      <tbody>
        {plugins.map((plugin) => {
          const permission = deletePermission(plugin);
          const items: OverflowMenuItem[] = [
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
            ...(permission.shown
              ? [
                  {
                    id: 'delete',
                    label: 'Delete',
                    tone: 'danger' as const,
                    icon: <Trash2 aria-hidden="true" />,
                    disabledReason: permission.reason,
                    onSelect: () => onDelete(plugin),
                  },
                ]
              : []),
          ];
          return (
            <TableRow
              key={plugin.id}
              data-plugin-id={plugin.id}
              link={{
                to: '/plugins',
                search: { plugin: plugin.id, action: undefined },
              }}
              onOpen={() => onSelect(plugin.id)}
            >
              <TableCell className="py-3">
                <div className="flex flex-wrap items-baseline gap-x-2">
                  <TableRowLink className="font-medium wrap-anywhere">
                    {plugin.name}
                  </TableRowLink>
                  {plugin.is_builtin ? (
                    <span className="text-body-sm text-text-faint">
                      Built-in
                    </span>
                  ) : null}
                  {plugin.label && !plugin.is_builtin ? (
                    <span className="text-body-sm text-text-faint wrap-anywhere">
                      {plugin.label}
                    </span>
                  ) : null}
                </div>
                <div className="mt-0.5 max-w-[65ch] text-text-muted">
                  {pluginSummary(plugin)}
                </div>
                <div className="mt-1 text-body-sm text-text-faint sm:hidden">
                  Used by <UsedBy plugin={plugin} />
                </div>
              </TableCell>
              <TableCell className="max-sm:hidden">
                <UsedBy plugin={plugin} />
              </TableCell>
              <TableCell className="text-right">
                <OverflowMenu
                  label={`More actions for ${plugin.name}`}
                  items={items}
                  className="!bg-transparent hover:!bg-raise"
                />
              </TableCell>
            </TableRow>
          );
        })}
      </tbody>
    </Table>
  );
}

function CatalogSkeleton() {
  return (
    <div
      role="status"
      aria-busy="true"
      aria-label="Loading the plugin library"
      className="flex flex-col gap-10"
    >
      {[3, 1].map((rows) => (
        <div key={rows}>
          <Skeleton className="h-5 w-44" />
          <div className="mt-4 border-t border-row">
            {Array.from({ length: rows }).map((_, index) => (
              <div
                key={index}
                className="flex flex-col gap-2 border-b border-row py-3.5"
              >
                <Skeleton className="h-4 w-48" />
                <Skeleton className="h-4 w-full max-w-lg" />
              </div>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

/** The library, grouped by what a plugin does to a request. */
export function PluginCatalog({
  onSelectPlugin,
  onUpload,
}: {
  onSelectPlugin: (id: string) => void;
  onUpload?: () => void;
}) {
  const registry = usePluginRegistry();
  const [pendingDelete, setPendingDelete] = useState<PluginEntry | null>(null);
  /** Whose deletion was asked last, and its row; kept while the dialog closes. */
  const asked = useRef({ id: '', row: 0 });
  const rows = () => [
    ...document.querySelectorAll<HTMLElement>('tr[data-plugin-id]'),
  ];
  if (isPermissionDenied(registry.error)) return <PermissionState />;

  const entries = registry.data?.entries;
  if (!entries) {
    return registry.isError ? (
      <LoadFailure
        what="the plugin library"
        error={registry.error}
        onRetry={registry.refetch}
        retrying={registry.isFetching}
      />
    ) : (
      <CatalogSkeleton />
    );
  }

  const unknown = entries.filter(
    (plugin) => !SLOTS.some((slot) => supportsSlot(plugin, slot.id)),
  );
  const groups = [
    ...SLOTS.map((slot) => ({
      id: slot.id as string,
      title: slot.purpose,
      context: undefined,
      plugins: entries.filter((plugin) => supportsSlot(plugin, slot.id)),
    })),
    {
      id: 'unknown',
      title: 'Purpose unknown',
      context: 'cc-lb could not read what these files do.',
      plugins: unknown,
    },
  ].filter((group) => group.plugins.length > 0);

  const unused = entries.filter((plugin) => plugin.refcount === 0).length;

  return (
    <>
      {unused > 0 ? (
        <p
          data-testid="plugin-count-slot"
          className="mb-4 text-body tabular-nums text-text-faint"
        >
          {unused} unused
        </p>
      ) : null}
      {registry.isError ? (
        <LoadFailure
          stale
          what="the plugin library"
          error={registry.error}
          onRetry={registry.refetch}
          retrying={registry.isFetching}
        />
      ) : null}
      {entries.length === 0 ? (
        <EmptyState
          headingLevel={2}
          title="No plugins yet"
          action={
            onUpload ? (
              <Button variant="primary" onClick={onUpload}>
                Upload plugin
              </Button>
            ) : undefined
          }
        />
      ) : (
        groups.map((group) => (
          <Section key={group.id} title={group.title} subtitle={group.context}>
            <PluginTable
              label={group.title}
              plugins={group.plugins}
              onSelect={onSelectPlugin}
              onDelete={(plugin) => {
                asked.current = {
                  id: plugin.id,
                  row: rows().findIndex(
                    (row) => row.dataset.pluginId === plugin.id,
                  ),
                };
                setPendingDelete(plugin);
              }}
            />
          </Section>
        ))
      )}
      <PluginDeleteDialog
        plugin={
          pendingDelete &&
          (entries.find(({ id }) => id === pendingDelete.id) ?? pendingDelete)
        }
        onClose={() => setPendingDelete(null)}
        // Back to the menu; without it, to the row that took its place.
        finalFocus={() => {
          const left = rows();
          return left.some((row) => row.dataset.pluginId === asked.current.id)
            ? true
            : (left[Math.min(asked.current.row, left.length - 1)] ??
                document.getElementById(PAGE_TITLE_ID));
        }}
      />
    </>
  );
}
