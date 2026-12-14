import { useId, useState } from 'react';
import {
  type ActorAssignment,
  ADMIN,
  mayAssign,
  type RbacRole,
  type RbacSettings,
  type RbacUpdate,
  VIEWER,
} from '../../lib/rbac';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, ConfirmDialog, ToggleSwitch } from '../ui/primitives';
import { Select } from '../ui/Select';

const BUILT_INS = [
  { value: VIEWER, label: 'Viewer' },
  { value: ADMIN, label: 'Admin' },
];

type BindingEditor = {
  editable: boolean;
  pending: boolean;
  can: (permission: string) => boolean;
  onChange: (change: RbacUpdate) => void;
};

export function AccessActorRow({
  record: { actor, bindings },
  roles,
  editable,
  pending,
  can,
  onChange,
}: BindingEditor & {
  record: ActorAssignment;
  roles: readonly RbacRole[];
}) {
  const name = actor.display_name || actor.email || actor.subject;
  const binding = bindings.find(
    ({ role_id }) => role_id === VIEWER || role_id === ADMIN,
  );
  const hasCustom = bindings.some(
    ({ role_id }) => role_id !== VIEWER && role_id !== ADMIN,
  );
  const disabled = actor.disabled_at_unix_secs !== null;
  const customHintId = useId();
  const [statusReview, setStatusReview] = useState<{
    change: Extract<RbacUpdate, { kind: 'actor-status' }>;
    opener: HTMLInputElement;
    open: boolean;
  } | null>(null);
  const options = BUILT_INS.map((option) => ({
    ...option,
    disabled: !mayAssign(
      roles.find(({ id }) => id === option.value),
      can,
    ),
  }));

  const changeRole = (value: string) => {
    if (value === binding?.role_id) return;
    const role = roles.find(({ id }) => id === value);
    if (role) {
      onChange({
        kind: 'replace',
        actorId: actor.id,
        etag: actor.etag,
        role: { role_id: role.id, role_etag: role.etag },
      });
    } else if (!value && binding) {
      onChange({
        kind: 'unbind',
        actorId: actor.id,
        etag: actor.etag,
        bindingId: binding.id,
      });
    }
  };

  return (
    <li className="grid min-w-0 gap-x-5 gap-y-2 py-3 sm:grid-cols-[minmax(0,1fr)_auto] sm:items-start">
      <div className="min-w-0 space-y-0.5">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="text-label text-text wrap-anywhere">{name}</span>
          <span className="text-caption text-text-faint">
            {actor.kind === 'human' ? 'Human' : 'Service'}
          </span>
          {disabled ? (
            <Badge tone="warn">Disabled</Badge>
          ) : !editable ? (
            <Badge>Enabled</Badge>
          ) : null}
        </div>
        {actor.email && actor.email !== name ? (
          <p className="text-caption text-text-muted wrap-anywhere">
            {actor.email}
          </p>
        ) : null}
        <p className="font-mono text-data text-text-faint wrap-anywhere">
          {actor.authority} · {actor.subject}
        </p>
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <div className="w-28 shrink-0">
          <Select
            aria-label={`Built-in role for ${name}`}
            aria-describedby={hasCustom ? customHintId : undefined}
            size="sm"
            value={binding?.role_id ?? ''}
            allLabel="No role"
            options={options}
            onChange={changeRole}
            disabled={
              !editable ||
              disabled ||
              pending ||
              (!binding && options.every((option) => option.disabled))
            }
          />
        </div>
        {editable ? (
          <ToggleSwitch
            label="Enabled"
            aria-label={`Enabled for ${name}`}
            variant="compact"
            checked={!disabled}
            disabled={pending}
            onChange={(event) =>
              setStatusReview({
                change: {
                  kind: 'actor-status',
                  actorId: actor.id,
                  etag: actor.etag,
                  disabled: !disabled,
                },
                opener: event.currentTarget,
                open: true,
              })
            }
          />
        ) : null}
      </div>
      {hasCustom ? (
        <p
          id={customHintId}
          className="text-caption text-text-muted sm:col-span-full"
        >
          Custom roles also grant access. This picker changes only the built-in
          role.
        </p>
      ) : null}
      {statusReview ? (
        <ConfirmDialog
          open={statusReview.open}
          onOpenChange={(open) => setStatusReview({ ...statusReview, open })}
          finalFocus={() => statusReview.opener}
          title={`${statusReview.change.disabled ? 'Disable' : 'Enable'} ${name}?`}
          description={
            statusReview.change.disabled
              ? 'This blocks new admin requests from this identity and removes all its role assignments, including custom assignments.'
              : 'This allows the identity to sign in again. It does not restore any role assignments.'
          }
          confirmLabel={
            statusReview.change.disabled ? 'Disable actor' : 'Enable actor'
          }
          destructive={statusReview.change.disabled}
          confirmDisabled={pending || !editable}
          onConfirm={() => onChange(statusReview.change)}
        />
      ) : null}
    </li>
  );
}

export function AccessDefaultRole({
  settings,
  viewer,
  editable,
  pending,
  can,
  onChange,
}: BindingEditor & { settings: RbacSettings; viewer?: RbacRole }) {
  const eligibleId = useId();
  const canSetViewer =
    settings.viewer_default_eligible && mayAssign(viewer, can);
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-5 gap-y-2 border-y border-row py-3">
      <div>
        <div className="flex items-center gap-1.5 text-label text-text">
          Default role
          <HelpIcon
            label="About the default role"
            text="Applies only to newly enrolled humans. Changing the default does not change existing assignments."
          />
        </div>
        <p id={eligibleId} className="text-caption text-text-muted">
          {settings.viewer_default_eligible
            ? 'Adopted Viewer is eligible'
            : 'Adopted Viewer is not eligible'}
        </p>
      </div>
      <div className="w-28 shrink-0">
        <Select
          aria-label="Default role"
          aria-describedby={eligibleId}
          size="sm"
          allLabel="None"
          value={settings.default_role_id ?? ''}
          options={[
            { value: VIEWER, label: 'Viewer', disabled: !canSetViewer },
          ]}
          disabled={
            !editable || pending || (!settings.default_role_id && !canSetViewer)
          }
          onChange={(value) => {
            if (value === (settings.default_role_id ?? '')) return;
            if (!value) {
              onChange({ kind: 'default', etag: settings.etag, role: null });
            } else if (viewer && canSetViewer) {
              onChange({
                kind: 'default',
                etag: settings.etag,
                role: { role_id: viewer.id, role_etag: viewer.etag },
              });
            }
          }}
        />
      </div>
    </div>
  );
}
