import {
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import { createFileRoute } from '@tanstack/react-router';
import { useMemo } from 'react';
import { AccessMode } from '../components/access/AccessMode';
import {
  AccessActorRow,
  AccessDefaultRole,
} from '../components/access/AccessPeople';
import { AccessRelease } from '../components/access/AccessRelease';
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

  return (
    <div className="max-w-3xl space-y-12 lg:space-y-16">
      <AccessMode
        mode={settings?.mode ?? session.mode}
        etag={settings?.etag ?? session.settings_etag}
        sessionKind={session.kind}
        can={can}
        pending={update.isPending}
        onChange={submit}
      >
        {update.error ? (
          <Notice tone="warning" role="status" title="Change not applied">
            {policyErrorMessage(update.error)}
          </Notice>
        ) : null}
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
              viewer={roles.find(({ id }) => id === VIEWER)}
            />
          ) : (
            <PolicyLoading label="Loading default role" />
          )
        ) : null}
      </AccessMode>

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

      {readBindings ? (
        <Section title="People">
          {actorQuery.isError ? (
            <PolicyReadError
              error={actorQuery.error}
              retry={actorQuery.refetch}
            />
          ) : actorQuery.data ? (
            actorQuery.data.actors.length ? (
              <ul
                aria-label="Enrolled identities"
                className="divide-y divide-row border-y border-row"
              >
                {actorQuery.data.actors.map((record) => (
                  <AccessActorRow
                    key={record.actor.id}
                    {...bindingEditor}
                    record={record}
                    roles={roles}
                  />
                ))}
              </ul>
            ) : (
              <EmptyState
                title="No enrolled identities"
                description="Have an identity sign in once to add it to this list."
              />
            )
          ) : (
            <PolicyLoading label="Loading enrolled identities" />
          )}
        </Section>
      ) : null}
    </div>
  );
}

function PolicyLoading({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label}>
      <Skeleton className="h-5 w-40" />
    </div>
  );
}

function PolicyReadError({
  error,
  retry,
}: {
  error: unknown;
  retry: () => unknown;
}) {
  return isPermissionDenied(error) ? (
    <PermissionState headingLevel={3} />
  ) : (
    <Notice
      tone="danger"
      title="Could not load access policy"
      action={
        <Button size="sm" onClick={() => void retry()}>
          Retry
        </Button>
      }
    >
      Check the admin connection and try again.
    </Notice>
  );
}
