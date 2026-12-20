import { Button as SdkButton } from '@ui-sdk/react/button';
import { Checkbox, CheckboxIndicator } from '@ui-sdk/react/checkbox';
import { Input } from '@ui-sdk/react/input';
import {
  Popover,
  PopoverContent,
  PopoverTitle,
  PopoverTrigger,
} from '@ui-sdk/react/popover';
import {
  Check,
  Plus,
  Search,
  ShieldAlert,
  Star,
  Wrench,
  X,
} from 'lucide-react';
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
import {
  Badge,
  Card,
  ConfirmDialog,
  cx,
  EmptyState,
  INPUT_SM_CLASS,
  ToggleSwitch,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../ui/Table';

type BindingEditor = {
  editable: boolean;
  pending: boolean;
  can: (permission: string) => boolean;
  onChange: (change: RbacUpdate) => void;
};

type RolePickerState = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
};

export function roleRank(roleId: string): number {
  return roleId === VIEWER ? 0 : roleId === ADMIN ? 1 : 2;
}

export function fallbackRoleName(roleId: string): string {
  return roleId === VIEWER ? 'Viewer' : roleId === ADMIN ? 'Admin' : roleId;
}

export function sortRoles(roles: readonly RbacRole[]): RbacRole[] {
  return [...roles].sort(
    (a, b) =>
      roleRank(a.id) - roleRank(b.id) ||
      a.name.localeCompare(b.name) ||
      a.key.localeCompare(b.key),
  );
}

export function buildRoleLabels(
  roles: readonly RbacRole[],
): Map<string, string> {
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

function actorLabel(actor: ActorAssignment['actor']): string {
  return actor.display_name || actor.email || actor.subject;
}

function actorInitials(actor: ActorAssignment['actor']): string {
  const base = (actor.display_name || actor.email || actor.subject).trim();
  const parts = base.split(/[\s@._-]+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return base.slice(0, 2).toUpperCase();
}

function RoleChip({
  label,
  isAdmin,
  isCustom,
  removable,
  pending,
  actorName,
  onRemove,
}: {
  label: string;
  isAdmin: boolean;
  isCustom: boolean;
  removable: boolean;
  pending: boolean;
  actorName: string;
  onRemove?: () => void;
}) {
  return (
    <span
      className={cx(
        'inline-flex max-w-full min-w-0 items-center gap-1 rounded-sm border px-2 py-0.5 text-caption font-medium',
        isAdmin
          ? 'border-accent/40 bg-accent-dim text-accent-text'
          : isCustom
            ? 'border-subtle-strong bg-bg-sub text-text'
            : 'border-subtle bg-transparent text-text-muted',
      )}
    >
      <span className="min-w-0 wrap-anywhere">{label}</span>
      {removable && onRemove ? (
        <SdkButton
          type="button"
          aria-label={`Remove ${label} from ${actorName}`}
          disabled={pending}
          onClick={onRemove}
          className="inline-flex shrink-0 cursor-pointer items-center justify-center rounded-sm p-0.5 text-text-faint transition-colors hover:bg-overlay-4 hover:text-danger-text focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent disabled:control-disabled"
        >
          <X className="size-3" aria-hidden="true" />
        </SdkButton>
      ) : null}
    </span>
  );
}

function RoleMultiPopover({
  record,
  roles,
  roleLabels,
  starred,
  editable,
  pending,
  can,
  onChange,
  rolePicker,
}: BindingEditor & {
  record: ActorAssignment;
  roles: readonly RbacRole[];
  roleLabels: Map<string, string>;
  starred: ReadonlySet<string>;
  rolePicker?: RolePickerState;
}) {
  const { actor, bindings } = record;
  const disabled = actor.disabled_at_unix_secs !== null;
  if (!editable || disabled || roles.length === 0) return null;

  const name = actorLabel(actor);
  const bindingByRoleId = new Map(bindings.map((b) => [b.role_id, b]));
  const heldBuiltInId = bindingByRoleId.has(ADMIN)
    ? ADMIN
    : bindingByRoleId.has(VIEWER)
      ? VIEWER
      : null;
  const heldBuiltInLabel = heldBuiltInId
    ? (roleLabels.get(heldBuiltInId) ?? fallbackRoleName(heldBuiltInId))
    : null;
  const ordered = sortRoles(roles);

  const toggleRole = (role: RbacRole) => {
    const existing = bindingByRoleId.get(role.id);
    if (existing) {
      onChange({
        kind: 'unbind',
        actorId: actor.id,
        etag: actor.etag,
        bindingId: existing.id,
      });
      return;
    }
    if (!mayAssign(role, can)) return;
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
    <Popover open={rolePicker?.open} onOpenChange={rolePicker?.onOpenChange}>
      <PopoverTrigger
        type="button"
        disabled={pending}
        aria-label={`Manage roles for ${name}`}
        className="inline-flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-sm border border-dashed border-subtle-strong px-1.5 text-caption text-text-muted transition-colors hover:border-border-strong hover:bg-overlay-2 hover:text-text focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent disabled:control-disabled"
      >
        <Plus className="size-3" aria-hidden="true" />
        <span>Role</span>
      </PopoverTrigger>
      <PopoverContent
        sideOffset={6}
        align="start"
        collisionPadding={5}
        className="z-50 flex max-h-[min(20rem,var(--available-height))] w-64 flex-col rounded-md border border-subtle-strong bg-panel p-1.5 shadow-overlay outline-none data-closed:hidden"
      >
        <PopoverTitle
          render={<div />}
          className="shrink-0 truncate px-2 py-1 text-caption font-medium text-text-faint"
        >
          Roles · {name}
        </PopoverTitle>
        <div className="mt-0.5 min-h-0 space-y-0.5 overflow-y-auto">
          {ordered.map((role) => {
            const checked = bindingByRoleId.has(role.id);
            const allowed = checked || mayAssign(role, can);
            const label = roleLabels.get(role.id) ?? role.name;
            const willReplace =
              !checked && role.kind === 'builtin' && heldBuiltInLabel !== null;
            const risk = analyzeDefaultRoleRisk(role, starred);
            return (
              <Checkbox
                key={role.id}
                checked={checked}
                disabled={pending || !allowed}
                onCheckedChange={() => toggleRole(role)}
                className="flex w-full cursor-pointer items-start gap-2 rounded-sm px-2 py-1.5 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent disabled:control-disabled"
              >
                <span
                  className={cx(
                    'mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-xs border',
                    checked
                      ? 'border-accent bg-accent text-accent-ink'
                      : 'border-subtle-strong bg-bg-sub',
                  )}
                >
                  <CheckboxIndicator className="contents">
                    <Check className="size-3" strokeWidth={2.5} />
                  </CheckboxIndicator>
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5">
                    <span className="text-body-sm font-medium text-text wrap-anywhere">
                      {label}
                    </span>
                    <span className="text-caption tabular-nums text-text-faint">
                      {role.permissions.length}
                    </span>
                    {risk.accessManagement.length > 0 ? (
                      <ShieldAlert
                        className="size-3 shrink-0 text-danger-text"
                        aria-hidden="true"
                      />
                    ) : risk.starred.length > 0 ? (
                      <Star
                        className="size-3 shrink-0 fill-current text-warn-text"
                        aria-hidden="true"
                      />
                    ) : null}
                  </span>
                  {willReplace ? (
                    <span className="block text-caption text-text-faint">
                      Replaces {heldBuiltInLabel}
                    </span>
                  ) : null}
                </span>
              </Checkbox>
            );
          })}
        </div>
      </PopoverContent>
    </Popover>
  );
}

export function AccessActorRow({
  record,
  roles,
  starred,
  editable,
  pending,
  can,
  onChange,
  rolePicker,
}: BindingEditor & {
  record: ActorAssignment;
  roles: readonly RbacRole[];
  starred: ReadonlySet<string>;
  rolePicker?: RolePickerState;
}) {
  const { actor, bindings } = record;
  const name = actorLabel(actor);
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
  const assignedRoles = useMemo(
    () =>
      bindings
        .map((binding) => ({
          binding,
          role: roleById.get(binding.role_id),
          label:
            roleLabels.get(binding.role_id) ??
            fallbackRoleName(binding.role_id),
        }))
        .sort(
          (a, b) =>
            roleRank(a.binding.role_id) - roleRank(b.binding.role_id) ||
            a.label.localeCompare(b.label),
        ),
    [bindings, roleById, roleLabels],
  );

  return (
    <>
      <TableRow className="align-middle">
        <TableCell className="py-2.5">
          <div className="flex min-w-0 items-center gap-2.5">
            <span className="flex size-7 shrink-0 items-center justify-center rounded-full border border-subtle bg-bg-sub text-caption font-medium text-text-muted">
              {actor.kind === 'service' ? (
                <Wrench className="size-3.5" aria-hidden="true" />
              ) : (
                actorInitials(actor)
              )}
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="truncate font-medium text-text wrap-anywhere">
                  {name}
                </span>
                {actor.kind === 'service' ? <Badge>Service</Badge> : null}
                {disabled ? <Badge tone="warn">Disabled</Badge> : null}
              </div>
              <div className="flex items-center gap-1 text-caption text-text-faint">
                <span className="truncate">
                  {actor.email && actor.email !== name
                    ? actor.email
                    : actor.authority}
                </span>
                <HelpIcon
                  label={`Identity details for ${name}`}
                  text={`${actor.authority} · ${actor.subject}`}
                />
              </div>
            </div>
          </div>
        </TableCell>
        <TableCell className="py-2.5">
          <div className="flex flex-wrap items-center gap-1.5">
            {assignedRoles.length > 0 ? (
              assignedRoles.map(({ binding, role, label }) => (
                <RoleChip
                  key={binding.id}
                  label={label}
                  isAdmin={binding.role_id === ADMIN}
                  isCustom={role?.kind === 'custom'}
                  removable={editable && !disabled}
                  pending={pending}
                  actorName={name}
                  onRemove={() =>
                    onChange({
                      kind: 'unbind',
                      actorId: actor.id,
                      etag: actor.etag,
                      bindingId: binding.id,
                    })
                  }
                />
              ))
            ) : (
              <span className="text-caption text-text-faint">No roles</span>
            )}
            <RoleMultiPopover
              record={record}
              roles={roles}
              roleLabels={roleLabels}
              starred={starred}
              editable={editable}
              pending={pending}
              can={can}
              onChange={onChange}
              rolePicker={rolePicker}
            />
          </div>
        </TableCell>
        <TableCell className="py-2.5 text-right">
          {editable ? (
            <div className="inline-flex items-center justify-end">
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
            </div>
          ) : disabled ? (
            <Badge tone="warn">Disabled</Badge>
          ) : (
            <span className="text-caption text-text-faint">Active</span>
          )}
        </TableCell>
      </TableRow>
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
    </>
  );
}

export function AccessPeopleTable({
  actors,
  roles,
  starred,
  editable,
  pending,
  can,
  onChange,
}: BindingEditor & {
  actors: readonly ActorAssignment[];
  roles: readonly RbacRole[];
  starred: ReadonlySet<string>;
}) {
  const [query, setQuery] = useState('');
  const [roleFilter, setRoleFilter] = useState('');
  const [openRolePickerId, setOpenRolePickerId] = useState<string | null>(null);
  const roleLabels = useMemo(() => buildRoleLabels(roles), [roles]);
  const orderedRoles = useMemo(() => sortRoles(roles), [roles]);

  const filteredActors = useMemo(() => {
    const q = query.trim().toLowerCase();
    return actors.filter(({ actor, bindings }) => {
      if (roleFilter === '__none__' && bindings.length > 0) return false;
      if (
        roleFilter &&
        roleFilter !== '__none__' &&
        !bindings.some((b) => b.role_id === roleFilter)
      ) {
        return false;
      }
      if (!q) return true;
      return (
        (actor.display_name ?? '').toLowerCase().includes(q) ||
        (actor.email ?? '').toLowerCase().includes(q) ||
        actor.subject.toLowerCase().includes(q) ||
        actor.authority.toLowerCase().includes(q)
      );
    });
  }, [actors, query, roleFilter]);

  if (
    openRolePickerId !== null &&
    (!editable ||
      roles.length === 0 ||
      !filteredActors.some(
        ({ actor }) =>
          actor.id === openRolePickerId && actor.disabled_at_unix_secs === null,
      ))
  ) {
    setOpenRolePickerId(null);
  }

  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="relative min-w-0 flex-1 max-w-sm">
          <Search
            className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-text-faint"
            aria-hidden="true"
          />
          <Input
            type="search"
            aria-label="Filter people"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter by name, email, or subject..."
            className={cx(INPUT_SM_CLASS, 'pl-8')}
          />
        </div>
        {orderedRoles.length > 0 ? (
          <div className="w-44 shrink-0">
            <Select
              aria-label="Filter by role"
              size="sm"
              allLabel="All roles"
              value={roleFilter}
              onChange={setRoleFilter}
              options={[
                ...orderedRoles.map((r) => ({
                  value: r.id,
                  label: roleLabels.get(r.id) ?? r.name,
                })),
                { value: '__none__', label: 'No roles' },
              ]}
            />
          </div>
        ) : null}
      </div>

      <Card className="overflow-hidden">
        <div className="overflow-x-auto">
          <Table aria-label="Enrolled identities">
            <TableHead sticky={false}>
              <TableRow>
                <TableHeadCell className="w-[34%]">Identity</TableHeadCell>
                <TableHeadCell className="w-[46%]">Roles</TableHeadCell>
                <TableHeadCell className="w-[20%] text-right">
                  Access
                </TableHeadCell>
              </TableRow>
            </TableHead>
            <tbody>
              {filteredActors.map((record) => (
                <AccessActorRow
                  key={record.actor.id}
                  record={record}
                  roles={roles}
                  starred={starred}
                  editable={editable}
                  pending={pending}
                  can={can}
                  onChange={onChange}
                  rolePicker={{
                    open: openRolePickerId === record.actor.id,
                    onOpenChange: (open) =>
                      setOpenRolePickerId((current) =>
                        open
                          ? record.actor.id
                          : current === record.actor.id
                            ? null
                            : current,
                      ),
                  }}
                />
              ))}
              {filteredActors.length === 0 ? (
                <TableRow>
                  <TableCell colSpan={3} className="py-8">
                    <EmptyState
                      title="No matching identities"
                      description="Clear the filter to see all enrolled people."
                    />
                  </TableCell>
                </TableRow>
              ) : null}
            </tbody>
          </Table>
        </div>
      </Card>
    </div>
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
  const defaultRoleControlId = useId();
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
  const riskBadge = currentRisk?.accessManagement.length
    ? {
        tone: 'danger' as const,
        label: 'Admin default',
        text: 'Grants access management to every new sign-in',
      }
    : currentRisk?.starred.length
      ? {
          tone: 'warn' as const,
          label: 'Elevated default',
          text: 'Grants higher-risk permissions to every new sign-in',
        }
      : currentRisk?.otherWrite.length
        ? {
            tone: 'neutral' as const,
            label: 'Write default',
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
    <div className="flex flex-wrap items-center gap-2.5">
      <div className="flex items-center gap-1.5 text-caption font-medium text-text-muted">
        <span>Default for new sign-ins</span>
        <HelpIcon
          label="About the default role"
          text="Applies only to newly enrolled humans. Changing the default does not change existing assignments."
        />
      </div>
      <div className="w-40 shrink-0">
        <Select
          id={defaultRoleControlId}
          aria-label="Default role"
          aria-describedby={riskBadge ? riskCaptionId : undefined}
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
      {riskBadge ? (
        <span id={riskCaptionId} title={riskBadge.text}>
          <Badge tone={riskBadge.tone}>{riskBadge.label}</Badge>
          <span className="sr-only"> — {riskBadge.text}</span>
        </span>
      ) : null}
      {riskReview ? (
        <ConfirmDialog
          open={riskReview.open}
          onOpenChange={(open) => setRiskReview({ ...riskReview, open })}
          finalFocus={() => document.getElementById(defaultRoleControlId)}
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
