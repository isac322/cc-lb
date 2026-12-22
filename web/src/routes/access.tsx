import { useQueries, useQuery } from '@tanstack/react-query';
import { createFileRoute, Link, useNavigate } from '@tanstack/react-router';
import { type ReactNode, useMemo } from 'react';
import {
  AccessPeople,
  type PeopleView,
} from '../components/access/AccessPeople';
import {
  AccessPolicy,
  NewPeopleLoading,
} from '../components/access/AccessPolicy';
import { AccessRelease } from '../components/access/AccessRelease';
import { AccessRoles } from '../components/access/AccessRoles';
import { count } from '../components/access/permissions';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  EmptyState,
  Notice,
  Skeleton,
} from '../components/ui/primitives';
import { Tabs, tabPanelProps } from '../components/ui/Tabs';
import { ApiError, isPermissionDenied } from '../lib/api';
import { type AdminSession, useAuthSessionContext } from '../lib/authSession';
import { ADMIN, RBAC, rbacQueries, VIEWER } from '../lib/rbac';

type AccessSearch = PeopleView & { tab?: 'roles' | undefined };

const TAB_PREFIX = 'access-sections';
const optionalText = (value: unknown) =>
  typeof value === 'string' && value !== '' ? value : undefined;

export const Route = createFileRoute('/access')({
  validateSearch: (search: Record<string, unknown>): AccessSearch => ({
    tab: search.tab === 'roles' ? 'roles' : undefined,
    person: optionalText(search.person),
    role: optionalText(search.role),
    q: optionalText(search.q),
  }),
  component: AccessPage,
});

function AccessPage() {
  const session = useAuthSessionContext();
  return (
    <DocumentFrame
      title="Console access"
      subtitle={
        <>
          Who can open and change this console. To let someone send requests,{' '}
          <Link
            to="/principals"
            search={{ action: 'new' }}
            className="touch-target text-accent-text underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          >
            add a principal
          </Link>
          .
        </>
      }
    >
      {session ? <ConsoleAccess session={session} /> : null}
    </DocumentFrame>
  );
}

function ConsoleAccess({ session }: { session: AdminSession }) {
  const { can } = session;
  const search = Route.useSearch();
  const navigate = useNavigate({ from: '/access' });
  const readBindings = can(RBAC.bindingsRead);
  const readRoles = can(RBAC.rolesRead);

  const actorQuery = useQuery({
    ...rbacQueries.actors(),
    enabled: readBindings,
  });
  const rolesQuery = useQuery({ ...rbacQueries.roles(), enabled: readRoles });
  const settingsQuery = useQuery({
    ...rbacQueries.settings(),
    enabled: readBindings,
  });
  const actors = readBindings ? actorQuery.data?.actors : undefined;
  const roleData = readRoles ? rolesQuery.data : undefined;
  const roles = roleData?.roles ?? [];
  const settings =
    readBindings &&
    settingsQuery.data &&
    settingsQuery.data.etag >= session.settings_etag
      ? settingsQuery.data
      : undefined;
  // Role names are part of the people list and the policy sentence.
  const rolesPending = readRoles && rolesQuery.isPending;
  const starred = useMemo(
    () =>
      new Set(
        roleData?.catalog
          .filter((item) => item.starred)
          .map((item) => item.name),
      ),
    [roleData],
  );
  const pendingRoles = roles.filter(
    ({ id, proposal_pending }) =>
      proposal_pending && (id === ADMIN || id === VIEWER),
  );
  const proposals = useQueries({
    queries: pendingRoles.map(rbacQueries.proposal),
  });
  const updates = proposals.filter(
    ({ data, isError }) => isError || data?.proposal,
  ).length;

  if (!readBindings && !readRoles) return <PermissionState />;

  const bothTabs = readBindings && readRoles;
  const tab =
    !readBindings || (readRoles && search.tab === 'roles') ? 'roles' : 'people';
  const setTab = (next: 'people' | 'roles') =>
    navigate({
      search: (before) => ({
        ...before,
        tab: next === 'roles' ? 'roles' : undefined,
        person: undefined,
      }),
    });
  const showPeople = async (roleId: string) => {
    await navigate({ search: { role: roleId } });
    document
      .getElementById(tabPanelProps(TAB_PREFIX, 'people').id)
      ?.focus({ preventScroll: true });
  };

  return (
    <div className="flex flex-col gap-6">
      <AccessPolicy
        session={session}
        settings={rolesPending ? undefined : settings}
        settingsState={
          !readBindings ? null : settingsQuery.isError ? (
            <ReadError
              inline
              what="the role for new people"
              error={settingsQuery.error}
              retry={settingsQuery.refetch}
            />
          ) : (
            <NewPeopleLoading />
          )
        }
        roles={roles}
        actors={actors}
        starred={starred}
      />
      {bothTabs ? (
        <Tabs
          ariaLabel="Console access"
          idPrefix={TAB_PREFIX}
          value={tab}
          onChange={setTab}
          rule={false}
          items={[
            { value: 'people', label: 'People', trailing: actors?.length },
            {
              value: 'roles',
              label: 'Roles',
              trailing: roleData ? (
                <>
                  {roleData.roles.length}
                  {updates > 0 ? (
                    <span className="ml-1 text-warn-text">
                      {count(updates, 'update')}
                    </span>
                  ) : null}
                </>
              ) : undefined,
            },
          ]}
        />
      ) : null}
      <div
        {...(bothTabs ? tabPanelProps(TAB_PREFIX, tab) : {})}
        className="min-w-0 rounded-xs"
      >
        {tab === 'people' ? (
          <QueryView
            what="people"
            query={actorQuery}
            loading={<RowsLoading label="Loading people" />}
          >
            {rolesQuery.isError && !roleData && readRoles ? (
              <ReadError
                what="roles"
                error={rolesQuery.error}
                retry={rolesQuery.refetch}
              />
            ) : null}
            {rolesPending ? (
              <RowsLoading label="Loading people" />
            ) : actors && actors.length > 0 ? (
              <AccessPeople
                actors={actors}
                roles={roles}
                starred={starred}
                session={session}
                editable={can(RBAC.bindingsWrite)}
                view={search}
                onView={(change) =>
                  navigate({
                    search: (before) => ({ ...before, ...change }),
                    replace: !('person' in change),
                  })
                }
              />
            ) : (
              <EmptyState
                title="Nobody has signed in yet"
                description="People and services appear here after they first sign in. Then you can give them a role."
              />
            )}
          </QueryView>
        ) : (
          <QueryView
            what="roles"
            query={rolesQuery}
            loading={<RowsLoading label="Loading roles" />}
          >
            <AccessRoles
              roles={roles}
              catalogSize={roleData?.catalog.length ?? 0}
              actors={actors}
              defaultRoleId={settings?.default_role_id}
              starred={starred}
              viewAsRoleId={session.view_as?.role_id ?? null}
              onViewAs={session.setViewAsRole}
              onShowHolders={(roleId) => void showPeople(roleId)}
              updateFor={(role) => {
                const query = proposals[pendingRoles.indexOf(role)];
                if (!query) return null;
                return query.isError ? (
                  <ReadError
                    what={`the waiting ${role.name} update`}
                    error={query.error}
                    retry={query.refetch}
                  />
                ) : query.data ? (
                  <AccessRelease
                    role={role}
                    review={query.data}
                    actors={actors}
                    starred={starred}
                    session={session}
                  />
                ) : (
                  <div
                    role="status"
                    aria-label={`Loading the ${role.name} update`}
                  >
                    <Skeleton className="h-16" />
                  </div>
                );
              }}
            />
          </QueryView>
        )}
      </div>
    </div>
  );
}

/** Loading, first-load failure, or the data with a note when it is stale. */
function QueryView({
  what,
  query,
  loading,
  children,
}: {
  what: string;
  query: {
    data: unknown;
    isError: boolean;
    error: unknown;
    refetch: () => unknown;
  };
  loading: ReactNode;
  children: ReactNode;
}) {
  if (query.isError && (!query.data || isPermissionDenied(query.error))) {
    return <ReadError what={what} error={query.error} retry={query.refetch} />;
  }
  if (!query.data) return loading;
  return (
    <div className="flex flex-col gap-4">
      {query.isError ? (
        <Notice
          tone="warning"
          title={`Could not refresh ${what}`}
          action={<Button onClick={() => query.refetch()}>Retry</Button>}
        >
          This is the last list that loaded. It may be out of date.
        </Notice>
      ) : null}
      {children}
    </div>
  );
}

function ReadError({
  what,
  error,
  retry,
  inline = false,
}: {
  what: string;
  error: unknown;
  retry: () => unknown;
  inline?: boolean;
}) {
  if (isPermissionDenied(error)) {
    return inline ? (
      <span className="text-body text-text-faint">
        You need permission to see {what}.
      </span>
    ) : (
      <PermissionState headingLevel={3} />
    );
  }
  if (inline) {
    return (
      <span role="alert" className="flex flex-wrap items-center gap-x-2">
        <span className="text-body text-danger-text">
          Could not load {what}.
        </span>
        <Button variant="ghost" onClick={() => retry()}>
          Retry
        </Button>
      </span>
    );
  }
  return (
    <Notice
      tone="danger"
      title={`Could not load ${what}`}
      action={<Button onClick={() => retry()}>Retry</Button>}
    >
      {error instanceof ApiError
        ? `cc-lb answered with an error: ${error.message}`
        : 'cc-lb did not answer. Check that the server is running.'}
    </Notice>
  );
}

const LOADING_ROWS = [0, 1, 2, 3, 4, 5];

function RowsLoading({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} aria-busy="true">
      <Skeleton className="h-8 w-80 max-w-full" />
      <div className="mt-6">
        {LOADING_ROWS.map((row) => (
          <div
            key={row}
            className="flex h-14 items-center gap-6 border-b border-border-row"
          >
            <Skeleton className="h-4 w-2/5" />
            <Skeleton className="h-4 w-1/4" />
            <Skeleton className="ml-auto h-5 w-16" />
          </div>
        ))}
      </div>
    </div>
  );
}
