import { useNavigate } from '@tanstack/react-router';
import { useCallback, useEffect, useRef, useState } from 'react';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  useDefaultPluginChain,
  usePluginRegistry,
  useUploadWasm,
} from '../../lib/queries';
import { Route } from '../../routes/plugins';
import { HelpIcon } from '../ui/HelpIcon';
import { DocumentFrame } from '../ui/PageFrame';
import { PermissionState } from '../ui/PermissionState';
import {
  Badge,
  Button,
  Modal,
  Notice,
  Section,
  Skeleton,
} from '../ui/primitives';
import { BackToCatalogLink } from './BackToCatalogLink';
import { DefaultPluginChainsEditor } from './DefaultPluginChainsEditor';
import { PluginCatalog } from './PluginCatalog';
import { PluginDetail } from './PluginDetail';
import { PluginUploadCard } from './PluginUploadCard';

function PluginDetailSkeleton() {
  return (
    <div
      aria-busy="true"
      aria-label="Loading plugin details"
      className="space-y-12"
      role="status"
    >
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-x-10 gap-y-12">
        <div className="lg:col-span-2 space-y-12">
          <Section title="What this plugin does">
            <div className="space-y-5 min-h-64">
              <div className="space-y-2">
                <Skeleton className="h-4 w-24" />
                <Skeleton className="h-16" />
              </div>
              <div className="space-y-2">
                <Skeleton className="h-4 w-16" />
                <Skeleton className="h-16" />
              </div>
              <div className="space-y-2">
                <Skeleton className="h-4 w-32" />
                <Skeleton className="h-7 w-40" />
              </div>
            </div>
          </Section>

          <Section title="Used by">
            <div className="min-h-28">
              <Skeleton className="h-20" />
            </div>
          </Section>

          <Section title="Use this plugin">
            <div className="space-y-4 min-h-32">
              <Skeleton className="h-10" />
              <div className="flex flex-wrap gap-3">
                <Skeleton className="h-9 w-48" />
                <Skeleton className="h-9 w-44" />
              </div>
            </div>
          </Section>
        </div>

        <div className="space-y-12">
          <Section title="File details">
            <div className="space-y-3 min-h-64">
              <div className="flex justify-between">
                <Skeleton className="h-4 w-20" />
                <Skeleton className="h-4 w-16" />
              </div>
              <div className="flex justify-between">
                <Skeleton className="h-4 w-12" />
                <Skeleton className="h-4 w-20" />
              </div>
              <div className="flex justify-between">
                <Skeleton className="h-4 w-16" />
                <Skeleton className="h-4 w-32" />
              </div>
              <div className="flex justify-between">
                <Skeleton className="h-4 w-20" />
                <Skeleton className="h-4 w-24" />
              </div>
              <div className="flex justify-between">
                <Skeleton className="h-4 w-16" />
                <Skeleton className="h-4 w-32" />
              </div>
            </div>
          </Section>

          <Section title="Manage this plugin">
            <div className="space-y-6 min-h-72">
              <Skeleton className="h-16" />
              <Skeleton className="h-20" />
              <Skeleton className="h-16" />
            </div>
          </Section>
        </div>
      </div>
    </div>
  );
}

function PluginsCatalogFrame({
  activeTab,
  libraryCount,
  onSelectPlugin,
  onUpload,
  onChangeTab,
  uploadModal,
}: {
  activeTab: 'library' | 'defaults';
  libraryCount: number | undefined;
  onSelectPlugin: (id: string) => void;
  onUpload?: () => void;
  onChangeTab: (next: 'library' | 'defaults') => void;
  uploadModal: React.ReactNode;
}) {
  const defaultRouterChain = useDefaultPluginChain('router');
  const defaultShapeChain = useDefaultPluginChain('shape');
  const defaultCount =
    (defaultRouterChain.data?.entries.length ?? 0) +
    (defaultShapeChain.data?.entries.length ?? 0);

  return (
    <DocumentFrame<'library' | 'defaults'>
      title="Plugins"
      tabs={{
        idPrefix: 'plugins',
        ariaLabel: 'Plugins views',
        value: activeTab,
        onChange: onChangeTab,
        trailingLink: {
          to: '/principals',
          label: 'Principals',
        },
        items: [
          {
            value: 'library',
            label: 'Library',
            trailing:
              libraryCount !== undefined ? (
                <Badge tone="neutral">{libraryCount}</Badge>
              ) : undefined,
          },
          {
            value: 'defaults',
            label: 'Default chains',
            trailing:
              defaultRouterChain.data !== undefined &&
              defaultShapeChain.data !== undefined ? (
                <Badge tone="neutral">{defaultCount}</Badge>
              ) : undefined,
          },
        ],
      }}
    >
      {activeTab === 'defaults' ? (
        isPermissionDenied(defaultRouterChain.error) ||
        isPermissionDenied(defaultShapeChain.error) ? (
          <PermissionState />
        ) : (
          <DefaultPluginChainsEditor onNavigateToPlugin={onSelectPlugin} />
        )
      ) : (
        <PluginCatalog onSelectPlugin={onSelectPlugin} onUpload={onUpload} />
      )}
      {uploadModal}
    </DocumentFrame>
  );
}

export function PluginsPage() {
  const can = useOrdinaryPermission();
  const canUpload = can('plugins:upload');
  const { plugin: selectedPluginId, action, tab } = Route.useSearch();
  const navigate = useNavigate({ from: Route.id });
  const reg = usePluginRegistry();
  const upload = useUploadWasm();
  const handledUploadAction = useRef(false);
  const [uploadOpen, setUploadOpen] = useState(false);

  const activeTab = tab === 'defaults' ? 'defaults' : 'library';
  const denied = isPermissionDenied(reg.error);
  const libraryCount = denied ? undefined : reg.data?.entries.length;

  const setSelectedPluginId = (id: string | null) => {
    navigate({
      search: (previous) => ({
        ...previous,
        plugin: id || undefined,
      }),
    });
  };

  useEffect(() => {
    if (action !== 'upload') {
      handledUploadAction.current = false;
      return;
    }
    if (canUpload) setUploadOpen(true);
  }, [action, canUpload]);

  const consumeUploadAction = useCallback(() => {
    if (action !== 'upload' || handledUploadAction.current) return;
    handledUploadAction.current = true;
    navigate({
      replace: true,
      search: (previous) => ({ ...previous, action: undefined }),
    });
  }, [action, navigate]);

  const selectedPlugin = reg.data?.entries.find(
    (p) => p.id === selectedPluginId,
  );

  const handleUploaded = (id: string) => {
    setUploadOpen(false);
    setSelectedPluginId(id);
  };

  const hasRegistryData = reg.data !== undefined;
  const detailLoading =
    Boolean(selectedPluginId) &&
    (Boolean(reg.isLoading) || (Boolean(reg.isPending) && !hasRegistryData));
  const detailError =
    Boolean(selectedPluginId) && Boolean(reg.isError) && !hasRegistryData;
  const backToCatalog = () => setSelectedPluginId(null);

  const uploadModal = (
    <Modal
      open={canUpload && uploadOpen}
      onOpenChange={setUploadOpen}
      preventDismiss={upload.isPending}
      size="md"
      title="Upload plugin"
    >
      <PluginUploadCard
        upload={upload}
        bare
        autoFocus
        onAutoFocus={consumeUploadAction}
        onUploaded={handleUploaded}
      />
    </Modal>
  );

  if (selectedPluginId && denied) {
    return (
      <DocumentFrame
        back={<BackToCatalogLink onBack={backToCatalog} />}
        title="Plugins"
      >
        <PermissionState />
      </DocumentFrame>
    );
  }

  if (detailLoading || detailError || selectedPlugin) {
    return (
      <DocumentFrame
        back={<BackToCatalogLink onBack={backToCatalog} />}
        title={
          selectedPlugin ? (
            <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span className="break-all">{selectedPlugin.name}</span>
              {selectedPlugin.is_builtin ? (
                <span className="inline-flex items-center gap-1.5">
                  <Badge tone="neutral">Built-in</Badge>
                  <HelpIcon
                    label="Built-in plugin"
                    text="Built-in plugins cannot be edited or deleted."
                  />
                </span>
              ) : null}
            </span>
          ) : detailError ? (
            'Plugins'
          ) : (
            <>
              <span className="sr-only">Loading plugin</span>
              <Skeleton as="span" className="block h-7 w-52 max-w-full" />
            </>
          )
        }
      >
        {detailLoading ? (
          <PluginDetailSkeleton />
        ) : detailError ? (
          <Notice
            tone="danger"
            title="Could not load plugin library"
            action={
              <Button size="sm" onClick={() => void reg.refetch()}>
                Retry
              </Button>
            }
          >
            Check the admin connection and try again.
          </Notice>
        ) : selectedPlugin ? (
          <PluginDetail plugin={selectedPlugin} onBack={backToCatalog} />
        ) : null}
        {uploadModal}
      </DocumentFrame>
    );
  }

  return (
    <PluginsCatalogFrame
      activeTab={activeTab}
      libraryCount={libraryCount}
      onSelectPlugin={setSelectedPluginId}
      onUpload={canUpload ? () => setUploadOpen(true) : undefined}
      onChangeTab={(nextTab) => {
        void navigate({
          search: (previous) => ({
            ...previous,
            tab: nextTab === 'defaults' ? 'defaults' : undefined,
          }),
        });
      }}
      uploadModal={uploadModal}
    />
  );
}
