import { Link, useNavigate } from '@tanstack/react-router';
import { ChevronLeft, Eraser } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { failureText } from '../../lib/errors';
import {
  useDefaultPluginChain,
  useGcPlugins,
  usePluginRegistry,
} from '../../lib/queries';
import { Route } from '../../routes/plugins';
import { ImpactDialog } from '../kit/ImpactDialog';
import { OverflowMenu } from '../kit/OverflowMenu';
import { PAGE_TITLE_ID } from '../layout/pageTitle';
import { useShellTitle } from '../layout/shellTitle';
import { LoadFailure } from '../ui/LoadFailure';
import { DocumentFrame } from '../ui/PageFrame';
import { PermissionState } from '../ui/PermissionState';
import { Button, EmptyState, Skeleton } from '../ui/primitives';
import { DefaultPluginChainsEditor } from './DefaultPluginChainsEditor';
import { PluginCatalog } from './PluginCatalog';
import { PluginDetail } from './PluginDetail';
import { PluginUploadDialog } from './PluginUploadDialog';

function DetailSkeleton() {
  return (
    <div
      role="status"
      aria-busy="true"
      aria-label="Loading plugin details"
      className="flex flex-col gap-10"
    >
      <div className="flex flex-col gap-3">
        <Skeleton className="h-7 w-56" />
        <Skeleton className="h-4 w-full max-w-md" />
      </div>
      {[4, 3, 2].map((rows) => (
        <div key={rows}>
          <Skeleton className="h-5 w-32" />
          <div className="mt-4 border-t border-row">
            {Array.from({ length: rows }).map((_, index) => (
              <div
                key={index}
                className="flex h-12 items-center gap-6 border-b border-row"
              >
                <Skeleton className="h-4 w-24" />
                <Skeleton className="h-4 w-full max-w-sm" />
              </div>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

/** "Clean up old uploads", behind the page's overflow menu. */
function CleanUpDialog({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const gc = useGcPlugins();
  const close = () => {
    gc.reset();
    onClose();
  };
  return (
    <ImpactDialog
      open={open}
      title="Clean up old uploads?"
      stops={['Deletes files that no listed plugin uses.']}
      lost={['To get one back, upload it again.']}
      confirmLabel="Clean up old uploads"
      pending={gc.isPending}
      error={
        gc.error && failureText('The old uploads were not deleted', gc.error)
      }
      onCancel={close}
      onConfirm={() => {
        if (gc.isPending) return;
        gc.mutate(undefined, {
          onSuccess: ({ count }) => {
            close();
            toast.success(
              count === 0
                ? 'There were no old uploads to delete'
                : `Deleted ${count} old ${count === 1 ? 'upload' : 'uploads'}`,
            );
          },
        });
      }}
    />
  );
}

export function PluginsPage() {
  const can = useOrdinaryPermission();
  const canUpload = can('plugins:upload');
  const { plugin: selectedId, action, tab } = Route.useSearch();
  const navigate = useNavigate({ from: Route.id });
  const registry = usePluginRegistry();
  const router = useDefaultPluginChain('router');
  const shape = useDefaultPluginChain('shape');
  const [uploadOpen, setUploadOpen] = useState(false);
  const [cleanUpOpen, setCleanUpOpen] = useState(false);

  const select = useCallback(
    (id: string | undefined, { replace = false } = {}) =>
      void navigate({
        replace,
        search: (previous) => ({ ...previous, plugin: id }),
        // Going back, focus brings the row left into view.
        resetScroll: id !== undefined,
      }),
    [navigate],
  );

  // Leaving a plugin hands focus back to where it was opened from.
  const openId = useRef(selectedId);
  useEffect(() => {
    const left = openId.current;
    openId.current = selectedId;
    if (!left || selectedId) return;
    const opener =
      document.querySelector<HTMLElement>(
        `[data-plugin-id="${CSS.escape(left)}"]`,
      ) ?? document.getElementById(PAGE_TITLE_ID);
    opener?.focus();
  }, [selectedId]);

  // `?action=upload` opens the dialog once and leaves the address.
  useEffect(() => {
    if (action !== 'upload') return;
    if (canUpload) setUploadOpen(true);
    void navigate({
      replace: true,
      search: (previous) => ({ ...previous, action: undefined }),
    });
  }, [action, canUpload, navigate]);

  const selected = registry.data?.entries.find(
    (plugin) => plugin.id === selectedId,
  );
  useShellTitle(null, selected?.name);

  const uploadDialog = canUpload ? (
    <PluginUploadDialog
      open={uploadOpen}
      onOpenChange={setUploadOpen}
      onUploaded={(id) => {
        setUploadOpen(false);
        select(id);
      }}
    />
  ) : null;

  if (selectedId) {
    return (
      <DocumentFrame
        title="Plugins"
        back={
          <Link
            to="/plugins"
            search={{ plugin: undefined, action: undefined, tab }}
            resetScroll={false}
            className="-mt-2 -mb-3 -ml-1 flex min-h-11 w-fit items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8"
          >
            <ChevronLeft
              aria-hidden="true"
              className="size-4"
              strokeWidth={1.75}
            />
            {tab === 'defaults' ? 'Defaults for new principals' : 'All plugins'}
          </Link>
        }
      >
        {selected ? (
          <PluginDetail
            plugin={selected}
            // Nothing is left to come back to.
            onDeleted={() => select(undefined, { replace: true })}
          />
        ) : isPermissionDenied(registry.error) ? (
          <PermissionState />
        ) : registry.data ? (
          <EmptyState
            headingLevel={2}
            title="This plugin no longer exists"
            action={
              <Button onClick={() => select(undefined)}>
                Show all plugins
              </Button>
            }
          />
        ) : registry.isError ? (
          <LoadFailure
            what="the plugin library"
            error={registry.error}
            onRetry={registry.refetch}
            retrying={registry.isFetching}
          />
        ) : (
          <DetailSkeleton />
        )}
        {uploadDialog}
      </DocumentFrame>
    );
  }

  const activeTab = tab === 'defaults' ? 'defaults' : 'library';
  const defaults =
    router.data && shape.data
      ? router.data.entries.length + shape.data.entries.length
      : undefined;
  const canClean = can('plugins:delete');
  return (
    <DocumentFrame<'library' | 'defaults'>
      title="Plugins"
      actions={
        activeTab === 'library' && (canUpload || canClean) ? (
          <div className="flex flex-wrap items-center gap-2 max-sm:mt-2">
            {/* An empty library offers the upload itself. */}
            {canUpload && registry.data?.entries.length !== 0 ? (
              <Button variant="primary" onClick={() => setUploadOpen(true)}>
                Upload plugin
              </Button>
            ) : null}
            {canClean ? (
              <OverflowMenu
                label="More plugin actions"
                items={[
                  {
                    id: 'clean-up',
                    label: 'Clean up old uploads',
                    icon: <Eraser aria-hidden="true" />,
                    onSelect: () => setCleanUpOpen(true),
                  },
                ]}
              />
            ) : null}
          </div>
        ) : undefined
      }
      tabs={{
        idPrefix: 'plugins',
        ariaLabel: 'Plugin views',
        value: activeTab,
        onChange: (next) =>
          void navigate({
            search: (previous) => ({
              ...previous,
              tab: next === 'defaults' ? 'defaults' : undefined,
            }),
          }),
        trailingLink:
          activeTab === 'defaults'
            ? { to: '/principals', label: 'Principals' }
            : undefined,
        items: [
          {
            value: 'library',
            label: 'Library',
            trailing: registry.data?.entries.length,
          },
          {
            value: 'defaults',
            label: 'Defaults for new principals',
            trailing: defaults,
          },
        ],
      }}
    >
      {activeTab === 'library' ? (
        <PluginCatalog
          onSelectPlugin={(id) => select(id)}
          onUpload={canUpload ? () => setUploadOpen(true) : undefined}
        />
      ) : isPermissionDenied(router.error) ||
        isPermissionDenied(shape.error) ? (
        <PermissionState />
      ) : (
        <DefaultPluginChainsEditor onNavigateToPlugin={(id) => select(id)} />
      )}
      {uploadDialog}
      <CleanUpDialog open={cleanUpOpen} onClose={() => setCleanUpOpen(false)} />
    </DocumentFrame>
  );
}
