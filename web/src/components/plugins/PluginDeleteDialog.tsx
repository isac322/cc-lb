import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../lib/api';
import { serverSentence } from '../../lib/errors';
import {
  type PluginEntry,
  type PluginReference,
  qk,
  useDeletePlugin,
  usePluginReferences,
} from '../../lib/queries';
import { ImpactDialog } from '../kit/ImpactDialog';
import {
  Button,
  type DialogFinalFocusOption,
  Skeleton,
} from '../ui/primitives';
import { slotName, sortReferences } from './slots/model';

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
  finalFocus,
}: {
  /** As the library has it now, not as it was when the dialog opened. */
  plugin: PluginEntry | null;
  onClose: () => void;
  onDeleted?: () => void;
  /** Where focus goes when the opener was deleted with the plugin. */
  finalFocus?: DialogFinalFocusOption;
}) {
  const del = useDeletePlugin();
  const queryClient = useQueryClient();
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
      if (!(cause instanceof ApiError && [404, 409].includes(cause.status))) {
        setError(serverSentence(cause) ?? 'The plugin was not deleted.');
        return;
      }
      // The uses or the plugin changed since they were listed: list them again.
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: qk.pluginRegistry }),
        refs.refetch(),
      ]);
      const library = queryClient.getQueryData<{ entries: PluginEntry[] }>(
        qk.pluginRegistry,
      );
      if (library && !library.entries.some(({ id }) => id === plugin.id)) {
        toast.info(`${plugin.name} was already deleted`);
        (onDeleted ?? onClose)();
        return;
      }
      setError('Its uses changed. Check the list.');
      return;
    }
    toast.success(`${plugin.name} deleted`);
    (onDeleted ?? onClose)();
  };

  return (
    <ImpactDialog
      open={plugin !== null}
      title={`Delete ${plugin?.name ?? 'plugin'}?`}
      stops={
        !inUse
          ? ['Nothing uses it.']
          : sortReferences(refs.data?.references ?? []).map(referenceSentence)
      }
      lost={['The plugin file. To get it back, upload it again.']}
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
      finalFocus={finalFocus}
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
