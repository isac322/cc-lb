import { useQueries } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Check } from 'lucide-react';
import { type ReactNode, useLayoutEffect } from 'react';
import {
  getJson,
  isPermissionDenied,
  type KeyListResponse,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { isAwaited } from '../../lib/isAwaited';
import {
  type Principal,
  qk,
  usePrincipals,
  useRecentEventsPage,
  useUpstreams,
} from '../../lib/queries';
import { PageSection } from '../kit/PageSection';
import { LoadFailure } from '../ui/LoadFailure';
import { buttonClassName, cx } from '../ui/primitives';

/** A new installation has a handful; asking for more would not change it. */
const KEYS_ASKED = 10;
const FIRST_SUCCESS = { status_class: '2xx' };
const ONE_EVENT = { kind: 'initial', limit: 1 } as const;

interface Step {
  id: string;
  title: string;
  detail?: string;
  done: boolean;
  action: (className: string) => ReactNode;
}

/** Whether any principal holds a live key. */
function useLiveKey(principals: readonly Principal[] | undefined) {
  const allowed = useOrdinaryPermission()('principal_keys:list');
  return useQueries({
    queries: (allowed ? (principals ?? []) : [])
      .slice(0, KEYS_ASKED)
      .map(({ id }) => ({
        queryKey: qk.principalKeys(id),
        queryFn: () =>
          getJson<KeyListResponse>(`/admin/v1/principals/${id}/keys`),
      })),
    combine: (results) => {
      const found = results.some(({ data }) =>
        data?.keys.some((key) => key.revoked_at_unix_secs == null),
      );
      return {
        data: found,
        // One key is enough; only without any does an unread list matter.
        error: found
          ? null
          : (results.find(({ isError, data }) => isError && !data)?.error ??
            null),
        isPending: !found && results.some(({ isPending }) => isPending),
        awaited: !found && results.some(isAwaited),
        refetch: () => {
          for (const result of results) if (!result.data) void result.refetch();
        },
      };
    },
  });
}

/**
 * The way from an empty installation to the first answered request. Mount it
 * while there is no upstream or no success is known; it asks once whether there
 * ever was one and then renders nothing.
 */
export function FirstRunChecklist({
  onSettled,
}: {
  /** Called once it is known whether there are steps to show. */
  onSettled?: () => void;
}) {
  const upstreamsQuery = useUpstreams();
  const principalsQuery = usePrincipals();
  const principals = principalsQuery.data?.principals;
  const succeeded = useRecentEventsPage(FIRST_SUCCESS, ONE_EVENT);
  const liveKey = useLiveKey(principals);
  const can = useOrdinaryPermission();
  const pending =
    upstreamsQuery.isPending ||
    principalsQuery.isPending ||
    succeeded.isPending ||
    liveKey.isPending;
  const awaited =
    [upstreamsQuery, principalsQuery, succeeded].some(isAwaited) ||
    liveKey.awaited;
  useLayoutEffect(() => {
    if (!awaited) onSettled?.();
  }, [awaited, onSettled]);
  if (pending) return null;
  // The page itself reports an upstream list that it could not read.
  if (!upstreamsQuery.data && !isPermissionDenied(upstreamsQuery.error))
    return null;
  // A read that failed is not a step that is still to do.
  const reads = [
    { what: 'principals', query: principalsQuery },
    { what: 'keys', query: { ...liveKey, data: liveKey.data || undefined } },
    { what: 'requests', query: succeeded },
  ];
  const failed = reads.find(
    ({ query: { data, error } }) =>
      data === undefined && error != null && !isPermissionDenied(error),
  );
  const answered = (succeeded.data?.events.length ?? 0) > 0;
  // Without any upstream the next request fails, whatever once succeeded.
  if (answered && upstreamsQuery.data?.upstreams.length !== 0) return null;

  if (failed)
    return (
      <PageSection title="Set up cc-lb">
        <LoadFailure
          what={failed.what}
          error={failed.query.error}
          onRetry={() => void failed.query.refetch()}
        />
      </PageSection>
    );

  // A list the viewer may not read counts as not done; its step says how.
  const [firstPrincipal] = principals ?? [];
  const hasUpstream = (upstreamsQuery.data?.upstreams.length ?? 0) > 0;
  const steps: readonly Step[] = [
    {
      id: 'upstream',
      title: 'Add an upstream',
      done: hasUpstream,
      action: (className) =>
        can('upstreams:create') ? (
          <Link
            to="/upstreams"
            search={{ action: 'new' }}
            className={className}
          >
            Add upstream
          </Link>
        ) : null,
    },
    {
      id: 'principal',
      title: 'Add a person or service',
      done: firstPrincipal !== undefined,
      action: (className) =>
        can('principals:create') ? (
          <Link
            to="/principals"
            search={{ action: 'new' }}
            className={className}
          >
            Add principal
          </Link>
        ) : null,
    },
    {
      id: 'key',
      title: 'Issue a key',
      detail: 'Not needed for sign-in through Federation.',
      done: liveKey.data,
      action: (className) =>
        firstPrincipal ? (
          <Link
            to="/principals"
            search={
              {
                selectedId: firstPrincipal.id,
                view: 'keys',
                dialog: 'issue-key',
              } as never
            }
            className={className}
          >
            {`Issue key for ${firstPrincipal.name}`}
          </Link>
        ) : null,
    },
    {
      id: 'client',
      title: 'Connect a tool',
      detail: 'Done with the first successful request.',
      done: answered,
      action: (className) => (
        <Link to="/connect" className={className}>
          Open Connect
        </Link>
      ),
    },
  ];
  const current = steps.findIndex((step) => !step.done);
  const done = steps.filter((step) => step.done).length;

  return (
    <PageSection
      title="Set up cc-lb"
      subtitle={`${done} of ${steps.length} done`}
    >
      <ol data-testid="first-run">
        {steps.map((step, index) => {
          const active = index === current;
          const action = step.done
            ? null
            : step.action(
                cx(
                  buttonClassName(active ? 'primary' : 'ghost'),
                  'max-sm:self-start',
                  !active && 'max-sm:-ml-[13px]',
                ),
              );
          return (
            <li
              key={step.id}
              aria-current={active ? 'step' : undefined}
              className="flex gap-4 border-t border-row py-4 first:border-t-0"
            >
              <span
                aria-hidden="true"
                className={cx(
                  'mt-px inline-flex size-6 shrink-0 items-center justify-center rounded-full text-caption font-medium tabular-nums',
                  step.done
                    ? 'bg-raise-2 text-text'
                    : active
                      ? 'bg-text text-bg'
                      : 'border border-subtle-strong text-text-faint',
                )}
              >
                {step.done ? (
                  <Check className="size-3.5" strokeWidth={2} />
                ) : (
                  index + 1
                )}
              </span>
              <div className="flex min-w-0 flex-1 flex-col gap-x-6 gap-y-3 sm:flex-row sm:items-center sm:justify-between">
                <div className="min-w-0">
                  <p
                    className={cx(
                      'text-body leading-6',
                      step.done ? 'text-text-muted' : 'font-medium text-text',
                    )}
                  >
                    {step.title}
                    {step.done ? <span className="sr-only">, done</span> : null}
                  </p>
                  {step.done || !step.detail ? null : (
                    <p className="max-w-[65ch] text-body text-text-muted">
                      {step.detail}
                    </p>
                  )}
                </div>
                {action}
              </div>
            </li>
          );
        })}
      </ol>
    </PageSection>
  );
}
