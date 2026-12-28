import { queryOptions } from '@tanstack/react-query';
import * as z from 'zod';
import {
  ApiError,
  deleteJson,
  getJson,
  isPermissionDenied,
  postJson,
  putJson,
  type RbacMode,
  RbacModeSchema,
} from './api';

export const RBAC_QUERY_KEY = ['rbac'] as const;
export const VIEWER = 'builtin:viewer';
export const ADMIN = 'builtin:admin';

export const RBAC = {
  rolesRead: 'admin_roles:read',
  rolesWrite: 'admin_roles:write',
  bindingsRead: 'admin_role_bindings:read',
  bindingsWrite: 'admin_role_bindings:write',
  escalate: 'admin_roles:escalate',
} as const;

export const MANAGER_PERMISSIONS = [
  RBAC.rolesWrite,
  RBAC.bindingsWrite,
  RBAC.escalate,
];

const counter = z.number().int().nonnegative();
const RoleSchema = z.object({
  id: z.string(),
  key: z.string(),
  name: z.string(),
  kind: z.enum(['builtin', 'custom']),
  etag: counter,
  permissions: z.array(z.string()),
  unresolved_permission_count: counter,
  proposal_pending: z.boolean(),
});
const RolesSchema = z.object({
  catalog: z.array(z.object({ name: z.string(), starred: z.boolean() })),
  roles: z.array(RoleSchema),
});
const ProposalSchema = z.object({
  release: z.string(),
  epoch: counter,
  additions: z.array(z.string()),
  removals: z.array(z.string()),
  requires_clear_default: z.boolean().optional().default(false),
  release_notes: z.string().nullish(),
});
const ReviewedProposalSchema = z.object({
  role_id: z.string(),
  etag: counter,
  proposal: ProposalSchema.nullable(),
});
const ActorSchema = z.object({
  id: z.string(),
  authority: z.string(),
  subject: z.string(),
  kind: z.enum(['human', 'service']),
  email: z.string().nullable(),
  display_name: z.string().nullable(),
  disabled_at_unix_secs: counter.nullable(),
  first_seen_at_unix_secs: counter.optional(),
  etag: counter,
});
const ActorsSchema = z.object({
  actors: z.array(
    z.object({
      actor: ActorSchema,
      bindings: z.array(z.object({ id: z.string(), role_id: z.string() })),
    }),
  ),
});
const SettingsSchema = z.object({
  mode: RbacModeSchema,
  default_role_id: z.string().nullable(),
  etag: counter,
  viewer_default_eligible: z.boolean().optional(),
});

export type RbacRole = z.infer<typeof RoleSchema>;
export type ActorAssignment = z.infer<typeof ActorsSchema>['actors'][number];
export type RbacSettings = z.infer<typeof SettingsSchema>;
export type ReviewedProposal = z.infer<typeof ReviewedProposalSchema>;

const BASE = '/admin/v1/rbac';
const rolePath = (id: string) => `${BASE}/roles/${encodeURIComponent(id)}`;
const actorPath = (id: string) => `${BASE}/actors/${encodeURIComponent(id)}`;

function policyQuery<T>(
  key: readonly string[],
  path: string,
  schema: z.ZodType<T>,
) {
  return queryOptions({
    queryKey: [...RBAC_QUERY_KEY, ...key],
    queryFn: async ({ signal }) =>
      schema.parse(await getJson(path, { signal })),
    meta: { inlineError: true },
    refetchOnMount: 'always',
    refetchOnWindowFocus: 'always',
  });
}

export const rbacQueries = {
  roles: () => policyQuery(['roles'], `${BASE}/roles`, RolesSchema),
  actors: () => policyQuery(['actors'], `${BASE}/actors`, ActorsSchema),
  settings: () => policyQuery(['settings'], `${BASE}/settings`, SettingsSchema),
  proposal: (role: RbacRole) =>
    policyQuery(
      ['proposal', role.id, String(role.etag)],
      `${rolePath(role.id)}/proposal`,
      ReviewedProposalSchema,
    ),
};

type RoleSelection = { role_id: string; role_etag: number };

export type ModeChange = {
  kind: 'mode';
  from: RbacMode;
  to: RbacMode;
  etag: number;
};

export type RbacUpdate =
  | ModeChange
  | { kind: 'bind'; actorId: string; etag: number; role: RoleSelection }
  | { kind: 'replace'; actorId: string; etag: number; role: RoleSelection }
  | { kind: 'unbind'; actorId: string; etag: number; bindingId: string }
  | { kind: 'actor-status'; actorId: string; etag: number; disabled: boolean }
  | { kind: 'default'; etag: number; role: RoleSelection | null }
  | {
      kind: 'apply';
      roleId: string;
      etag: number;
      epoch: number;
      release: string;
    };

export function updateRbac(update: RbacUpdate) {
  const options = { ifMatch: update.etag };
  switch (update.kind) {
    case 'mode':
      return postJson(
        `${BASE}/settings/mode`,
        { from: update.from, to: update.to },
        options,
      );
    case 'bind':
      return postJson(
        `${actorPath(update.actorId)}/bindings`,
        update.role,
        options,
      );
    case 'replace':
      return putJson(
        `${actorPath(update.actorId)}/bindings/builtin`,
        update.role,
        options,
      );
    case 'unbind':
      return deleteJson(
        `${actorPath(update.actorId)}/bindings/${encodeURIComponent(update.bindingId)}`,
        options,
      );
    case 'actor-status':
      return postJson(
        `${actorPath(update.actorId)}/${update.disabled ? 'disable' : 'enable'}`,
        {},
        options,
      );
    case 'default':
      return update.role
        ? putJson(`${BASE}/settings/default`, update.role, options)
        : deleteJson(`${BASE}/settings/default`, options);
    case 'apply':
      return postJson(
        `${rolePath(update.roleId)}/apply`,
        { epoch: update.epoch, release: update.release },
        options,
      );
  }
}

export function policyErrorMessage(error: unknown): string {
  if (isPermissionDenied(error)) {
    return 'Your current permissions do not allow this change.';
  }
  if (error instanceof ApiError) {
    if (error.status === 428) {
      return 'The server needs a fresh review before it can save this change. Review the current values and try again.';
    }
    if (
      error.status === 409 &&
      (error.code === 'rbac_conflict' || error.code?.startsWith('stale_'))
    ) {
      return 'Access changed before this update. Review the current values and try again.';
    }
    if (error.status < 500 && error.message) return error.message;
  }
  return 'Could not change access. Check the current values before trying again.';
}

export function mayAssign(
  role: RbacRole | undefined,
  can: (permission: string) => boolean,
) {
  return Boolean(
    role &&
      role.unresolved_permission_count === 0 &&
      (can(RBAC.escalate) || role.permissions.every(can)),
  );
}

const READ_ONLY_ACTION = /^(read|read_account|list|get)$/;
const RBAC_MANAGEMENT_WRITE: Record<string, true> = {
  [RBAC.rolesWrite]: true,
  [RBAC.bindingsWrite]: true,
  [RBAC.escalate]: true,
};

export type DefaultRoleRisk = {
  accessManagement: string[];
  starred: string[];
  otherWrite: string[];
  hasRisk: boolean;
};

export function analyzeDefaultRoleRisk(
  role: Pick<RbacRole, 'permissions'>,
  starred: ReadonlySet<string>,
): DefaultRoleRisk {
  const accessManagement: string[] = [];
  const starredPerms: string[] = [];
  const otherWrite: string[] = [];
  for (const perm of role.permissions) {
    if (RBAC_MANAGEMENT_WRITE[perm]) {
      accessManagement.push(perm);
    } else if (starred.has(perm)) {
      starredPerms.push(perm);
    } else {
      const sep = perm.indexOf(':');
      const action = sep >= 0 ? perm.slice(sep + 1) : perm;
      if (!READ_ONLY_ACTION.test(action)) {
        otherWrite.push(perm);
      }
    }
  }
  return {
    accessManagement,
    starred: starredPerms,
    otherWrite,
    hasRisk:
      accessManagement.length > 0 ||
      starredPerms.length > 0 ||
      otherWrite.length > 0,
  };
}

export function mayApply(
  role: RbacRole,
  review: ReviewedProposal,
  can: (permission: string) => boolean,
) {
  const proposal = review.proposal;
  if (
    !proposal ||
    role.etag !== review.etag ||
    !can(RBAC.rolesWrite) ||
    !can(RBAC.bindingsWrite)
  ) {
    return false;
  }
  // The server checks the complete pending list and its policy invariants.
  // For delegated writers, require the visible destination grants rather than
  // only the additions. Don't infer possession for unrecognized names.
  return (
    can(RBAC.escalate) ||
    (role.unresolved_permission_count === 0 &&
      proposal.additions.every(can) &&
      role.permissions.every(
        (name) => proposal.removals.includes(name) || can(name),
      ))
  );
}
