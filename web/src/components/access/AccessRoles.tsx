import { Button as SdkButton } from '@ui-sdk/react/button';
import { ChevronRight, Eye, Star } from 'lucide-react';
import { useMemo, useState } from 'react';
import {
  type ActorAssignment,
  analyzeDefaultRoleRisk,
  type RbacRole,
} from '../../lib/rbac';
import {
  Badge,
  Button,
  Card,
  CardBody,
  cx,
  EmptyState,
} from '../ui/primitives';
import { buildRoleLabels, sortRoles } from './AccessPeople';

function groupPermissionsByResource(
  permissions: readonly string[],
): Array<{ resource: string; actions: string[] }> {
  const map = new Map<string, string[]>();
  for (const perm of permissions) {
    const idx = perm.indexOf(':');
    const resource = idx >= 0 ? perm.slice(0, idx) : perm;
    const list = map.get(resource) ?? [];
    list.push(perm);
    map.set(resource, list);
  }
  return [...map.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([resource, actions]) => ({ resource, actions: actions.sort() }));
}

export function AccessRolesList({
  roles,
  actors,
  defaultRoleId,
  starred,
  activeViewAsRoleId,
  onViewAs,
}: {
  roles: readonly RbacRole[];
  actors?: readonly ActorAssignment[];
  defaultRoleId?: string | null;
  starred: ReadonlySet<string>;
  activeViewAsRoleId?: string | null;
  onViewAs?: (roleId: string) => void;
}) {
  const ordered = useMemo(() => sortRoles(roles), [roles]);
  const labels = useMemo(() => buildRoleLabels(roles), [roles]);
  const [expandedId, setExpandedId] = useState<string | null>(
    () =>
      ordered.find((r) => r.kind === 'custom')?.id ?? ordered[0]?.id ?? null,
  );

  if (ordered.length === 0) {
    return (
      <EmptyState
        title="No roles available"
        description="No roles were returned by the server."
      />
    );
  }

  return (
    <div className="space-y-3">
      {ordered.map((role) => {
        const expanded = expandedId === role.id;
        const label = labels.get(role.id) ?? role.name;
        const holders = actors
          ? actors.filter((a) => a.bindings.some((b) => b.role_id === role.id))
              .length
          : null;
        const risk = analyzeDefaultRoleRisk(role, starred);
        const groups = expanded
          ? groupPermissionsByResource(role.permissions)
          : [];
        const viewingThis = activeViewAsRoleId === role.id;
        return (
          <Card key={role.id} className="overflow-hidden">
            <div className="flex items-center gap-2 pr-3">
              <SdkButton
                type="button"
                aria-expanded={expanded}
                onClick={() => setExpandedId(expanded ? null : role.id)}
                className="flex min-w-0 flex-1 cursor-pointer items-center justify-between gap-4 px-4 py-3 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-accent"
              >
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <ChevronRight
                    className={cx(
                      'size-4 shrink-0 text-text-faint transition-transform',
                      expanded && 'rotate-90',
                    )}
                    aria-hidden="true"
                  />
                  <span className="font-medium text-text wrap-anywhere">
                    {label}
                  </span>
                  <Badge>
                    {role.kind === 'builtin' ? 'Built-in' : 'Custom'}
                  </Badge>
                  {defaultRoleId === role.id ? (
                    <Badge
                      tone={
                        risk.accessManagement.length > 0
                          ? 'danger'
                          : risk.starred.length > 0
                            ? 'warn'
                            : 'neutral'
                      }
                    >
                      Default
                    </Badge>
                  ) : null}
                </div>
                <div className="flex shrink-0 items-center gap-4 text-caption tabular-nums text-text-muted">
                  {holders !== null ? <span>{holders} assigned</span> : null}
                  <span>{role.permissions.length} permissions</span>
                </div>
              </SdkButton>
              {viewingThis ? (
                <Badge tone="warn">Viewing</Badge>
              ) : onViewAs ? (
                <Button
                  size="sm"
                  variant="secondary"
                  iconLeft={<Eye className="size-3.5" aria-hidden="true" />}
                  aria-label={`View as ${label}`}
                  onClick={() => onViewAs(role.id)}
                >
                  View as
                </Button>
              ) : null}
            </div>
            {expanded ? (
              <CardBody className="border-t border-row pt-3">
                {groups.length > 0 ? (
                  <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                    {groups.map(({ resource, actions }) => (
                      <div
                        key={resource}
                        className="rounded-sm border border-subtle bg-bg-sub p-2.5"
                      >
                        <div className="flex items-center justify-between gap-2 text-caption font-medium text-text-muted">
                          <span className="font-mono truncate">{resource}</span>
                          <span className="shrink-0 tabular-nums text-text-faint">
                            {actions.length}
                          </span>
                        </div>
                        <ul className="mt-1.5 space-y-0.5">
                          {actions.map((perm) => (
                            <li
                              key={perm}
                              className="flex items-center gap-1.5 font-mono text-data text-text"
                            >
                              <span className="truncate">
                                {perm.split(':')[1] ?? perm}
                              </span>
                              {starred.has(perm) ? (
                                <>
                                  <Star
                                    className="size-3 shrink-0 fill-current text-warn-text"
                                    aria-hidden="true"
                                  />
                                  <span className="sr-only">
                                    Higher-risk permission
                                  </span>
                                </>
                              ) : null}
                            </li>
                          ))}
                        </ul>
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="text-caption text-text-faint">
                    This role grants no permissions.
                  </p>
                )}
              </CardBody>
            ) : null}
          </Card>
        );
      })}
    </div>
  );
}
