import { useState } from 'react';
import { toast } from 'sonner';
import {
  type PluginEntry,
  type PluginReference,
  useDeletePlugin,
  usePluginReferences,
} from '../../lib/queries';
import { ImpactDialog } from '../kit/ImpactDialog';
import { Button, Skeleton } from '../ui/primitives';
import { slotName } from './slots/model';

function referenceSentence(reference: PluginReference): string {
  switch (reference.kind) {
    case 'plugin_chain':
      return `${reference.principal_name ?? reference.principal_id} loses this ${slotName(reference.slot)}`;
    case 'default_principal_plugin_chain':
      return `New principals start without this ${slotName(reference.slot)}`;
    default:
      return `Warm-up requests for ${reference.upstream_name ?? reference.upstream_id} are sent unchanged`;
  }
}

/** Deletes a plugin and, when it is in use, every place that uses it. */
export function PluginDeleteDialog({
  plugin,
  onClose,
  onDeleted,
}: {
  plugin: PluginEntry | null;
  onClose: () => void;
  onDeleted?: () => void;
}) {
  const del = useDeletePlugin();
  const [error, setError] = useState<string | null>(null);
  const inUse = (plugin?.refcount ?? 0) > 0;
  const refs = usePluginReferences(plugin && inUse ? plugin.id : null);
  // The server refuses a cascading delete without the fingerprint of the uses
  // the operator saw, so the button waits for the list.
  const fingerprint = refs.data?.reference_fingerprint;
  const waiting = inUse && !fingerprint;

  const close = () => {
    setError(null);
    onClose();
  };
  const confirm = async () => {
    if (!plugin || waiting || del.isPending) return;
    setError(null);
    try {
      await del.mutateAsync({
        id: plugin.id,
        revision: plugin.revision,
        cascade: inUse,
        referenceFingerprint: fingerprint,
      });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      return;
    }
    toast.success(`Deleted ${plugin.name}`);
    (onDeleted ?? onClose)();
  };

  return (
    <ImpactDialog
      open={plugin !== null}
      title={`Delete ${plugin?.name ?? 'plugin'}?`}
      stops={
        !inUse
          ? ['Nothing uses this plugin, so no request changes.']
          : (refs.data?.references.map(referenceSentence) ?? [])
      }
      lost={[
        'The plugin file. To get it back, upload it again and add it where it was used.',
      ]}
      confirmLabel={`Delete ${plugin?.name ?? 'plugin'}`}
      confirmDisabledReason={
        waiting
          ? refs.isError
            ? 'Its uses could not be loaded'
            : 'Checking where it is used'
          : undefined
      }
      pending={del.isPending}
      error={error}
      onConfirm={() => void confirm()}
      onCancel={close}
    >
      {waiting ? (
        refs.isError ? (
          <div className="flex flex-wrap items-center justify-between gap-3 text-body text-text-muted">
            The places that use it could not be loaded, so it cannot be deleted
            yet.
            <Button
              loading={refs.isFetching}
              onClick={() => void refs.refetch()}
            >
              Retry
            </Button>
          </div>
        ) : (
          <div
            role="status"
            aria-label="Checking where it is used"
            className="flex flex-col gap-2"
          >
            {Array.from({ length: Math.min(plugin?.refcount ?? 1, 4) }).map(
              (_, index) => (
                <Skeleton key={index} className="h-4 w-full" />
              ),
            )}
          </div>
        )
      ) : null}
    </ImpactDialog>
  );
}
