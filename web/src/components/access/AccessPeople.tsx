import { Star } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import {
  type ActorAssignment,
  ADMIN,
  analyzeDefaultRoleRisk,
  type DefaultRoleRisk,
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

function sortDefaultRoles(roles: readonly RbacRole[]): RbacRole[] {
  const order = (role: RbacRole) =>
    role.id === VIEWER ? 0 : role.id === ADMIN ? 1 : 2;
  return [...roles].sort(
    (a, b) => order(a) - order(b) || a.name.localeCompare(b.name),
  );
}

export function AccessDefaultRole({
  settings,
  roles,
  starred,
  editable,
  pending,
  can,
  onChange,
}: BindingEditor & {
  settings: RbacSettings;
  roles: readonly RbacRole[];
  starred: ReadonlySet<string>;
}) {
  const riskCaptionId = useId();
  const [riskReview, setRiskReview] = useState<{
    role: RbacRole;
    risk: DefaultRoleRisk;
    etag: number;
    open: boolean;
  } | null>(null);

  const orderedRoles = useMemo(() => sortDefaultRoles(roles), [roles]);
  const options = orderedRoles.map((role) => ({
    value: role.id,
    label: role.name,
    disabled: !mayAssign(role, can),
  }));
  const anyAssignable = options.some((option) => !option.disabled);
  const currentRole = settings.default_role_id
    ? roles.find(({ id }) => id === settings.default_role_id)
    : undefined;
  const currentRisk = currentRole
    ? analyzeDefaultRoleRisk(currentRole, starred)
    : null;
  const riskCaption = currentRisk?.accessManagement.length
    ? {
        tone: 'text-danger-text',
        text: 'Grants access management to every new sign-in',
      }
    : currentRisk?.starred.length
      ? {
          tone: 'text-warn-text',
          text: 'Grants higher-risk permissions to every new sign-in',
        }
      : currentRisk?.otherWrite.length
        ? {
            tone: 'text-text-muted',
            text: 'Grants write permissions to every new sign-in',
          }
        : null;

  const applyDefault = (role: RbacRole | null, etag = settings.etag) => {
    onChange({
      kind: 'default',
      etag,
      role: role ? { role_id: role.id, role_etag: role.etag } : null,
    });
  };

  return (
    <div className="flex flex-wrap items-center justify-between gap-x-5 gap-y-2 border-y border-row py-3">
      <div className="min-w-0">
        <div className="flex items-center gap-1.5 text-label text-text">
          Default role
          <HelpIcon
            label="About the default role"
            text="Applies only to newly enrolled humans. Changing the default does not change existing assignments."
          />
        </div>
        {riskCaption ? (
          <p id={riskCaptionId} className={`text-caption ${riskCaption.tone}`}>
            {riskCaption.text}
          </p>
        ) : null}
      </div>
      <div className="w-44 shrink-0">
        <Select
          aria-label="Default role"
          aria-describedby={riskCaption ? riskCaptionId : undefined}
          size="sm"
          allLabel="None"
          value={settings.default_role_id ?? ''}
          options={options}
          disabled={
            !editable ||
            pending ||
            (!settings.default_role_id && !anyAssignable)
          }
          onChange={(value) => {
            if (value === (settings.default_role_id ?? '')) return;
            if (!value) {
              applyDefault(null);
              return;
            }
            const target = roles.find(({ id }) => id === value);
            if (!target || !mayAssign(target, can)) return;
            const risk = analyzeDefaultRoleRisk(target, starred);
            if (risk.hasRisk) {
              setRiskReview({
                role: target,
                risk,
                etag: settings.etag,
                open: true,
              });
            } else {
              applyDefault(target);
            }
          }}
        />
      </div>
      {riskReview ? (
        <ConfirmDialog
          open={riskReview.open}
          onOpenChange={(open) => setRiskReview({ ...riskReview, open })}
          size="md"
          title={`Set ${riskReview.role.name} as default role?`}
          description={`Every newly enrolled human identity will automatically receive ${riskReview.role.name} on first sign-in.`}
          confirmLabel="Set default role"
          destructive={
            riskReview.risk.accessManagement.length > 0 ||
            riskReview.risk.starred.length > 0
          }
          confirmDisabled={pending || !editable}
          onConfirm={() => applyDefault(riskReview.role, riskReview.etag)}
        >
          <div className="space-y-3 pt-1 text-body-sm">
            {riskReview.risk.accessManagement.length > 0 ? (
              <RiskPermissionGroup
                label="Access management"
                tone="text-danger-text"
                permissions={riskReview.risk.accessManagement}
              />
            ) : null}
            {riskReview.risk.starred.length > 0 ? (
              <RiskPermissionGroup
                label="Higher-risk permissions"
                tone="text-warn-text"
                permissions={riskReview.risk.starred}
                showStar
              />
            ) : null}
            {riskReview.risk.otherWrite.length > 0 ? (
              <RiskPermissionGroup
                label="Write, export, and operational permissions"
                tone="text-text-muted"
                permissions={riskReview.risk.otherWrite}
              />
            ) : null}
          </div>
        </ConfirmDialog>
      ) : null}
    </div>
  );
}

function RiskPermissionGroup({
  label,
  tone,
  permissions,
  showStar = false,
}: {
  label: string;
  tone: string;
  permissions: readonly string[];
  showStar?: boolean;
}) {
  return (
    <div className="min-w-0">
      <p className={`text-label ${tone}`}>
        {label}{' '}
        <span className="font-normal tabular-nums text-text-faint">
          ({permissions.length})
        </span>
      </p>
      <ul className="mt-1 grid gap-x-4 gap-y-0.5 sm:grid-cols-2">
        {permissions.map((name) => (
          <li key={name} className="flex min-w-0 items-center gap-1.5">
            <code className="font-mono text-data text-text wrap-anywhere">
              {name}
            </code>
            {showStar ? (
              <>
                <Star
                  className="size-3 shrink-0 fill-current text-warn-text"
                  aria-hidden="true"
                />
                <span className="sr-only">Higher-risk permission</span>
              </>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}
