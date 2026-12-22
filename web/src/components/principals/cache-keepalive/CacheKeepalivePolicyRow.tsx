import { useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  type Principal,
  usePrincipalWritePending,
  useUpdatePrincipalCacheKeepalive,
} from '../../../lib/queries';
import { undoToast } from '../../kit/undoToast';
import { ValueRow } from '../../kit/ValueRow';
import { ToggleSwitch } from '../../ui/primitives';
import { isEditConflict } from '../draft';
import { DURATION_UNITS, inUnits } from '../UnitNumberField';
import { CacheKeepaliveSettingsDrawer } from './CacheKeepaliveSettingsDrawer';
import { DEFAULT_KEEPALIVE_CONFIG } from './settingsDraft';

/** Keepalive as one policy: the switch applies at once, Edit opens the rest. */
export function CacheKeepalivePolicyRow({
  principal,
}: {
  principal: Principal;
}) {
  const canEdit = useOrdinaryPermission()('cache_keepalive:update');
  const update = useUpdatePrincipalCacheKeepalive();
  // Sibling writes bump the revision this switch would submit.
  const locked = usePrincipalWritePending(principal.id) > 0;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const config = principal.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG;

  const apply = (
    enabled: boolean,
    base: Pick<Principal, 'revision' | 'cache_keepalive'>,
    offerUndo: boolean,
  ) =>
    update.mutate(
      {
        id: principal.id,
        expected_revision: base.revision,
        cache_keepalive: {
          ...(base.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG),
          enabled,
        },
      },
      {
        onSuccess: (updated) => {
          const message = `Cache keepalive turned ${enabled ? 'on' : 'off'} for ${principal.name}`;
          if (!offerUndo) {
            toast.success(message);
            return;
          }
          // Undo writes against the revision this write produced, so it is
          // refused if someone else wrote since.
          undoToast({
            message,
            onUndo: () => apply(!enabled, updated, false),
          });
        },
        onError: (error) =>
          toast.error(
            isEditConflict(error)
              ? `${principal.name} was changed somewhere else. Reload and try again.`
              : `Cache keepalive was not changed: ${error.message}`,
          ),
      },
    );

  return (
    <>
      <ValueRow
        data-testid="cache-keepalive-policy-row"
        label="Cache keepalive"
        value={
          <ToggleSwitch
            variant="compact"
            role="switch"
            aria-label="Cache keepalive"
            aria-busy={update.isPending || undefined}
            checked={config.enabled}
            data-testid="cache-keepalive-switch"
            disabled={!canEdit || locked}
            onChange={() => {
              if (canEdit && !locked) apply(!config.enabled, principal, true);
            }}
          />
        }
        note={
          config.enabled
            ? `Renews idle prompt caches, up to ${config.max_refreshes_per_session} times and ${inUnits(config.max_total_duration_secs, DURATION_UNITS)} per session`
            : 'Idle prompt caches expire as usual'
        }
        editLabel="Edit cache keepalive settings"
        onEdit={() => setSettingsOpen(true)}
        disabledReason={
          canEdit ? undefined : 'You need permission to change cache keepalive.'
        }
      />
      <CacheKeepaliveSettingsDrawer
        open={canEdit && settingsOpen}
        onOpenChange={setSettingsOpen}
        principal={principal}
      />
    </>
  );
}
