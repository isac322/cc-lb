import { Star, X } from 'lucide-react';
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

type BindingEditor = {
  editable: boolean;
  pending: boolean;
  can: (permission: string) => boolean;
  onChange: (change: RbacUpdate) => void;
};

function roleRank(roleId: string): number {
  return roleId === VIEWER ? 0 : roleId === ADMIN ? 1 : 2;
}

function fallbackRoleName(roleId: string): string {
  return roleId === VIEWER ? 'Viewer' : roleId === ADMIN ? 'Admin' : roleId;
}

function sortRoles(roles: readonly RbacRole[]): RbacRole[] {
  return [...roles].sort(
    (a, b) =>
      roleRank(a.id) - roleRank(b.id) ||
      a.name.localeCompare(b.name) ||
      a.key.localeCompare(b.key),
  );
}

function buildRoleLabels(roles: readonly RbacRole[]): Map<string, string> {
  const counts = new Map<string, number>();
  for (const role of roles) {
    counts.set(role.name, (counts.get(role.name) ?? 0) + 1);
  }
  const labels = new Map<string, string>();
  for (const role of roles) {
    const duplicate = (counts.get(role.name) ?? 0) > 1;
    labels.set(role.id, duplicate ? `${role.name} (${role.key})` : role.name);
  }
  return labels;
}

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
  const disabled = actor.disabled_at_unix_secs !== null;
  const [statusReview, setStatusReview] = useState<{
    change: Extract<RbacUpdate, { kind: 'actor-status' }>;
    opener: HTMLInputElement;
    open: boolean;
  } | null>(null);

  const roleById = useMemo(
    () => new Map(roles.map((role) => [role.id, role])),
    [roles],
  );
  const roleLabels = useMemo(() => buildRoleLabels(roles), [roles]);
  const assignedIds = useMemo(
    () => new Set(bindings.map(({ role_id }) => role_id)),
    [bindings],
  );
  const heldBuiltInId = assignedIds.has(ADMIN)
    ? ADMIN
    : assignedIds.has(VIEWER)
      ? VIEWER
      : null;
  const heldBuiltInLabel = heldBuiltInId
    ? (roleLabels.get(heldBuiltInId) ?? fallbackRoleName(heldBuiltInId))
    : null;
  const assignedRoles = useMemo(
    () =>
      bindings
        .map((binding) => ({
          binding,
          label:
            roleLabels.get(binding.role_id) ??
            fallbackRoleName(binding.role_id),
        }))
        .sort(
          (a, b) =>
            roleRank(a.binding.role_id) - roleRank(b.binding.role_id) ||
            a.label.localeCompare(b.label),
        ),
    [bindings, roleLabels],
  );
  const addOptions = useMemo(
    () =>
      sortRoles(roles)
        .filter((role) => !assignedIds.has(role.id))
        .map((role) => {
          const base = roleLabels.get(role.id) ?? role.name;
          const label =
            role.kind === 'builtin' && heldBuiltInLabel
              ? `${base} (replaces ${heldBuiltInLabel})`
              : base;
          return {
            value: role.id,
            label,
            disabled: !mayAssign(role, can),
          };
        }),
    [roles, assignedIds, roleLabels, heldBuiltInLabel, can],
  );

  const addRole = (value: string) => {
    if (!value) return;
    const role = roleById.get(value);
    if (!role) return;
    // The server allows at most one built-in role per actor; atomically swap
    // when the actor already holds the other built-in role.
    const kind =
      role.kind === 'builtin' && heldBuiltInId !== null ? 'replace' : 'bind';
    onChange({
      kind,
      actorId: actor.id,
      etag: actor.etag,
      role: { role_id: role.id, role_etag: role.etag },
    });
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
        {editable && !disabled && addOptions.length > 0 ? (
          <div className="w-36 shrink-0">
            <Select
              aria-label={`Add role for ${name}`}
              size="sm"
              value=""
              allLabel="Add role"
              options={addOptions}
              onChange={addRole}
              disabled={
                pending || addOptions.every((option) => option.disabled)
              }
            />
          </div>
        ) : null}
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
      <div className="flex flex-wrap items-center gap-1.5 sm:col-span-full">
        {assignedRoles.length > 0 ? (
          assignedRoles.map(({ binding, label }) => (
            <span
              key={binding.id}
              className="inline-flex max-w-full min-w-0 items-center gap-1 rounded-sm border border-subtle bg-bg-sub px-2 py-0.5 text-caption text-text"
            >
              <span className="min-w-0 wrap-anywhere">{label}</span>
              {editable && !disabled ? (
                <button
                  type="button"
                  aria-label={`Remove ${label} from ${name}`}
                  disabled={pending}
                  onClick={() =>
                    onChange({
                      kind: 'unbind',
                      actorId: actor.id,
                      etag: actor.etag,
                      bindingId: binding.id,
                    })
                  }
                  className="inline-flex shrink-0 items-center justify-center rounded-sm p-0.5 text-text-faint transition-colors hover:text-danger-text focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent control-disabled"
                >
                  <X className="size-3" aria-hidden="true" />
                </button>
              ) : null}
            </span>
          ))
        ) : (
          <span className="text-caption text-text-faint">No roles</span>
        )}
      </div>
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

  const orderedRoles = useMemo(() => sortRoles(roles), [roles]);
  const roleLabels = useMemo(() => buildRoleLabels(roles), [roles]);
  const options = orderedRoles.map((role) => ({
    value: role.id,
    label: roleLabels.get(role.id) ?? role.name,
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
