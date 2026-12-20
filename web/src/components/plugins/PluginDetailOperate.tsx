import { Input } from '@ui-sdk/react/input';
import { Trash2 } from 'lucide-react';
import { useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../lib/authSession';
import { type PluginEntry, usePatchPlugin } from '../../lib/queries';
import { Button, cx, INPUT_SM_CLASS, Section } from '../ui/primitives';

export function PluginDetailOperate({
  plugin,
  onDelete,
}: {
  plugin: PluginEntry;
  onDelete: () => void;
}) {
  const can = useOrdinaryPermission();
  const canRename = can('plugins:update');
  const canDelete = can(
    plugin.refcount > 0 ? 'plugin_chains:update' : 'plugins:delete',
  );
  const patch = usePatchPlugin();
  const [isEditingLabel, setIsEditingLabel] = useState(false);
  const [editLabelValue, setEditLabelValue] = useState(plugin.label ?? '');

  const handleSaveLabel = () => {
    patch.mutate(
      {
        id: plugin.id,
        label: editLabelValue || null,
        revision: plugin.revision,
      },
      {
        onSuccess: () => {
          toast.success('Label updated');
          setIsEditingLabel(false);
        },
      },
    );
  };

  if (plugin.is_builtin || (!canRename && !canDelete)) {
    return null;
  }

  return (
    <Section title="Manage this plugin">
      <div className="space-y-5">
        <div>
          <h3 className="text-title-card text-text">Label</h3>
          {canRename && isEditingLabel ? (
            // Phones: the input takes its own full-width row with Save and
            // Cancel under it; from `sm` all three share one row.
            <div
              aria-busy={patch.isPending}
              className="mt-2 flex flex-wrap gap-2 sm:flex-nowrap"
              data-testid="plugin-label-edit-form"
            >
              <Input
                type="text"
                aria-label="Plugin label"
                value={editLabelValue}
                onChange={(e) => setEditLabelValue(e.target.value)}
                disabled={patch.isPending}
                className={cx(
                  INPUT_SM_CLASS,
                  'min-w-0 flex-1 max-sm:h-10 max-sm:basis-full',
                )}
                placeholder="Optional label"
              />
              <Button
                variant="primary"
                loading={patch.isPending}
                disabled={patch.isPending}
                onClick={handleSaveLabel}
              >
                {patch.isPending ? 'Saving...' : 'Save'}
              </Button>
              <Button
                disabled={patch.isPending}
                onClick={() => {
                  setIsEditingLabel(false);
                  setEditLabelValue(plugin.label ?? '');
                }}
              >
                Cancel
              </Button>
            </div>
          ) : (
            <div className="mt-1 flex items-center justify-between gap-3">
              <span
                className={cx(
                  'min-w-0 truncate text-body',
                  plugin.label ? 'text-text' : 'text-text-faint',
                )}
              >
                {plugin.label || 'No label'}
              </span>
              {canRename ? (
                <Button size="sm" onClick={() => setIsEditingLabel(true)}>
                  Edit
                </Button>
              ) : null}
            </div>
          )}
        </div>
        {canDelete ? (
          <div className="border-t border-row pt-4">
            <Button variant="danger" size="sm" onClick={onDelete}>
              <Trash2 aria-hidden="true" strokeWidth={1.75} />
              Delete plugin
            </Button>
          </div>
        ) : null}
      </div>
    </Section>
  );
}
