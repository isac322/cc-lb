import {
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import { createFileRoute } from '@tanstack/react-router';
import { useMemo, useState } from 'react';
import { AccessMode } from '../components/access/AccessMode';
import {
  AccessDefaultRole,
  AccessPeopleTable,
} from '../components/access/AccessPeople';
import { AccessRelease } from '../components/access/AccessRelease';
import { AccessRolesList } from '../components/access/AccessRoles';
import { HelpIcon } from '../components/ui/HelpIcon';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  EmptyState,
  Notice,
  Section,
  Skeleton,
} from '../components/ui/primitives';
import { Tabs, tabPanelProps } from '../components/ui/Tabs';
import { ApiError, isPermissionDenied } from '../lib/api';
import { type AdminSession, useAuthSessionContext } from '../lib/authSession';
import {
  ADMIN,
  policyErrorMessage,
  RBAC,
  RBAC_QUERY_KEY,
  type RbacUpdate,
  rbacQueries,
  updateRbac,
  VIEWER,
} from '../lib/rbac';

export const Route = createFileRoute('/access')({ component: AccessPage });

function AccessPage() {
  const session = useAuthSessionContext();
  return (
    <DocumentFrame title="Access">
      {session ? <AccessPolicy session={session} /> : null}
    </DocumentFrame>
  );
}

function AccessPolicy({ session }: { session: AdminSession }) {
  const { can, refreshSession } = session;
  const qc = useQueryClient();
  const readBindings = can(RBAC.bindingsRead);
  const readRoles = can(RBAC.rolesRead);
  const editable = can(RBAC.bindingsWrite);
  const [selectedTab, setSelectedTab] = useState<'people' | 'roles'>('people');

  const actorQuery = useQuery({
    ...rbacQueries.actors(),
    enabled: readBindings,
  });
  const rolesQuery = useQuery({ ...rbacQueries.roles(), enabled: readRoles });
  const settingsQuery = useQuery({
    ...rbacQueries.settings(),
    enabled: readBindings,
  });
  const roleData =
    readRoles && !rolesQuery.isError ? rolesQuery.data : undefined;
  const starred = useMemo(
    () =>
      new Set(
        roleData?.catalog
          .filter((item) => item.starred)
          .map((item) => item.name),
      ),
    [roleData],
  );
  const roles = roleData?.roles ?? [];
  const pendingRoles = roles.filter(
    ({ id, proposal_pending }) =>
      proposal_pending && (id === ADMIN || id === VIEWER),
  );
  const proposals = useQueries({
    queries: pendingRoles.map(rbacQueries.proposal),
  });
  const showProposals = proposals.some(
    (query) => query.isPending || query.isError || query.data?.proposal,
  );

  const refresh = async () => {
    await Promise.all([
      qc.invalidateQueries({ queryKey: RBAC_QUERY_KEY }),
      refreshSession(),
    ]);
  };
  const update = useMutation({
    mutationFn: updateRbac,
    meta: { inlineError: true },
    onSuccess: refresh,
    onError: async (error) => {
      if (
        isPermissionDenied(error) ||
        (error instanceof ApiError &&
          (error.status === 409 || error.status === 428))
      ) {
        await refresh();
      }
    },
  });
  const submit = (change: RbacUpdate) => update.mutate(change);
  const settings =
    readBindings &&
    !settingsQuery.isError &&
    settingsQuery.data &&
    settingsQuery.data.etag >= session.settings_etag
      ? settingsQuery.data
      : undefined;
  const bindingEditor = {
    editable,
    pending: update.isPending,
    can,
    onChange: submit,
  };

  const activeTab: 'people' | 'roles' =
    readBindings && readRoles ? selectedTab : readBindings ? 'people' : 'roles';
  const peopleCount = actorQuery.data?.actors.length;
  const rolesCount = roleData?.roles.length;

  return (
    <div className="space-y-6">
      <AccessMode
        mode={settings?.mode ?? session.mode}
        etag={settings?.etag ?? session.settings_etag}
        sessionKind={session.kind}
        isViewingAs={session.view_as != null}
        can={can}
        pending={update.isPending}
        onChange={submit}
      >
        {readBindings ? (
          settingsQuery.isError ? (
            <PolicyReadError
              error={settingsQuery.error}
              retry={settingsQuery.refetch}
            />
          ) : settings ? (
            <AccessDefaultRole
              {...bindingEditor}
              settings={settings}
              roles={roles}
              starred={starred}
            />
          ) : (
            <PolicyLoading label="Loading default role" />
          )
        ) : null}
      </AccessMode>

      {update.error ? (
        <Notice tone="warning" role="status" title="Change not applied">
          {policyErrorMessage(update.error)}
        </Notice>
      ) : null}

      {!readBindings && !readRoles ? <PermissionState /> : null}

      {readRoles &&
      (showProposals || rolesQuery.isError || rolesQuery.isPending) ? (
        <Section
          title="Pending role updates"
          titleAddon={
            <HelpIcon
              label="About risk markers"
              text="A star marks a higher-risk permission, such as admitting credentials or changing who can administer the service."
            />
          }
        >
          {rolesQuery.isError ? (
            <PolicyReadError
              error={rolesQuery.error}
              retry={rolesQuery.refetch}
            />
          ) : rolesQuery.isPending ? (
            <PolicyLoading label="Loading role updates" />
          ) : (
            proposals.map((query, index) => {
              const role = pendingRoles[index];
              return query.isError ? (
                <PolicyReadError
                  key={role.id}
                  error={query.error}
                  retry={query.refetch}
                />
              ) : query.data ? (
                <AccessRelease
                  key={role.id}
                  role={role}
                  review={query.data}
                  starred={starred}
                  can={can}
                  pending={update.isPending}
                  onApply={submit}
                />
              ) : (
                <PolicyLoading key={role.id} label="Loading role update" />
              );
            })
          )}
        </Section>
      ) : null}

      {readBindings && readRoles ? (
        <Tabs
          ariaLabel="Access sections"
          idPrefix="access-sections"
          value={activeTab}
          onChange={setSelectedTab}
          items={[
            {
              value: 'people',
              label:
                peopleCount !== undefined
                  ? `People (${peopleCount})`
                  : 'People',
            },
            {
              value: 'roles',
              label:
                rolesCount !== undefined ? `Roles (${rolesCount})` : 'Roles',
            },
          ]}
        />
      ) : null}

      {readBindings && activeTab === 'people' ? (
        <div
          {...(readBindings && readRoles
            ? tabPanelProps('access-sections', 'people')
            : {})}
        >
          {actorQuery.isError ? (
            <PolicyReadError
              error={actorQuery.error}
              retry={actorQuery.refetch}
            />
          ) : actorQuery.data ? (
            actorQuery.data.actors.length ? (
              <AccessPeopleTable
                {...bindingEditor}
                actors={actorQuery.data.actors}
                roles={roles}
                starred={starred}
              />
            ) : (
              <EmptyState
                title="No enrolled identities"
                description="Human and service identities appear here after their first verified sign-in."
              />
            )
          ) : (
            <PolicyLoading label="Loading enrolled identities" />
          )}
        </div>
      ) : null}

      {readRoles && activeTab === 'roles' ? (
        <div
          {...(readBindings && readRoles
            ? tabPanelProps('access-sections', 'roles')
            : {})}
        >
          {rolesQuery.isError ? (
            <PolicyReadError
              error={rolesQuery.error}
              retry={rolesQuery.refetch}
            />
          ) : rolesQuery.isPending ? (
            <PolicyLoading label="Loading roles" />
          ) : (
            <AccessRolesList
              roles={roles}
              actors={
                readBindings && !actorQuery.isError
                  ? actorQuery.data?.actors
                  : undefined
              }
              defaultRoleId={settings?.default_role_id}
              starred={starred}
              activeViewAsRoleId={session.view_as?.role_id ?? null}
              onViewAs={(roleId) => void session.setViewAsRole(roleId)}
            />
          )}
        </div>
      ) : null}
    </div>
  );
}

function PolicyLoading({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="space-y-2 py-2">
      <Skeleton className="h-5 w-48" />
    </div>
  );
}

function PolicyReadError({
  error,
  retry,
}: {
  error: unknown;
  retry: () => void;
}) {
  if (isPermissionDenied(error)) {
    return <PermissionState headingLevel={3} />;
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 py-2 text-body-sm text-text-muted">
      <span>Could not load access data.</span>
      <Button size="sm" variant="secondary" onClick={retry}>
        Retry
      </Button>
    </div>
  );
}
