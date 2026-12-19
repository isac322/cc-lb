import { useId, useState } from 'react';
import type { Upstream } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useUpdateVertexPriorityRetry } from '../../lib/queries';
import { HelpIcon } from '../ui/HelpIcon';
import { Button, ToggleSwitch } from '../ui/primitives';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from './staleRevision';

export function VertexPriorityRetrySwitch({
  checked,
  disabled,
  onChange,
}: {
  checked: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}) {
  const costId = useId();
  return (
    <ToggleSwitch
      role="switch"
      variant="compact"
      label="Retry at Priority"
      labelHelp={
        <HelpIcon
          tone="warn"
          label="Priority retry and pricing"
          text="If Google reports a capacity limit on a Standard Gemini generation request, cc-lb retries once on this upstream at higher Priority rates."
        />
      }
      description={
        checked ? (
          <span id={costId} className="text-warn-text">
            Higher Priority rates apply to the retry.
          </span>
        ) : undefined
      }
      aria-describedby={checked ? costId : undefined}
      checked={checked}
      disabled={disabled}
      onChange={(event) => onChange(event.currentTarget.checked)}
    />
  );
}

export function VertexPriorityRetryRow({ upstream }: { upstream: Upstream }) {
  return <VertexPriorityRetryEditor key={upstream.id} upstream={upstream} />;
}

function VertexPriorityRetryEditor({ upstream }: { upstream: Upstream }) {
  const canEdit = useOrdinaryPermission()('upstreams:update');
  const update = useUpdateVertexPriorityRetry();
  const [draft, setDraft] = useState<{
    checked: boolean;
    revision: number;
  } | null>(null);
  const saved = upstream.vertex?.priority_retry ?? false;
  const error = update.error;

  return (
    <div className="py-2">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <VertexPriorityRetrySwitch
          checked={draft?.checked ?? saved}
          disabled={!canEdit || update.isPending}
          onChange={(checked) => {
            update.reset();
            setDraft(
              checked === saved
                ? null
                : { checked, revision: upstream.spec_revision },
            );
          }}
        />
        {draft && canEdit ? (
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              disabled={update.isPending}
              onClick={() => {
                update.reset();
                setDraft(null);
              }}
            >
              Cancel
            </Button>
            <Button
              size="sm"
              loading={update.isPending}
              onClick={() =>
                update.mutate(
                  {
                    id: upstream.id,
                    spec_revision: draft.revision,
                    priority_retry: draft.checked,
                  },
                  { onSuccess: () => setDraft(null) },
                )
              }
            >
              Save changes
            </Button>
          </div>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="mt-1 text-caption text-danger-text">
          {isStaleRevision(error) ? STALE_EDITOR_MESSAGE : error.message}
        </p>
      ) : null}
    </div>
  );
}
