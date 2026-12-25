import type { ReactNode } from 'react';
import { toast } from 'sonner';
import { failureText } from '../../../lib/errors';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  useDeletePrincipal,
  useFederationIdentities,
  useFederationRules,
  usePluginChain,
  usePrincipalKeys,
} from '../../../lib/queries';
import type { TimePreset } from '../../../lib/timePresets';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { Skeleton } from '../../ui/primitives';
import { useRefreshOnConflict, useSingleWrite } from './accessMutations';
import { plural, RANGE_LABEL } from './model';

/** Live keys, sign-ins and traffic: what stops with this principal. */
function useImpact(
  principal: Principal,
  requests: number | undefined,
  range: TimePreset,
) {
  const numbers = useNumbers();
  const keys = usePrincipalKeys(principal.id);
  const identities = useFederationIdentities(principal.id);
  const rules = useFederationRules();
  const live = (keys.data?.keys ?? []).filter(
    (key) => !key.revoked_at_unix_secs,
  );
  const lastUsed = Math.max(
    0,
    ...live.map((key) => key.last_used_at_unix_secs ?? 0),
  );
  const targeting = (rules.data?.rules ?? []).filter(
    (rule) =>
      rule.mapping_mode === 'explicit_principal' &&
      rule.target_principal_id === principal.id,
  );
  const linked = identities.data?.identities.length ?? 0;

  const traffic: ReactNode[] = [];
  // The last use of a key already says that the principal is at work.
  if (requests !== undefined && requests > 0 && lastUsed === 0) {
    traffic.push(
      `It sent ${numbers.exact(requests)} ${
        requests === 1 ? 'request' : 'requests'
      } in the ${RANGE_LABEL[range]}.`,
    );
  }
  const keyLine: ReactNode = keys.isPending ? (
    <Skeleton as="span" className="inline-block h-3 w-56" />
  ) : keys.data === undefined ? (
    'Its proxy keys could not be counted.'
  ) : live.length === 0 ? (
    'It has no active proxy key.'
  ) : (
    `${plural(numbers, live.length, 'proxy key')} ${
      live.length === 1 ? 'stops' : 'stop'
    } working, ${
      lastUsed > 0
        ? `last used ${numbers.ago(Date.now() / 1000 - lastUsed)}`
        : 'never used'
    }.`
  );
  const signInLines: ReactNode[] = [];
  if (rules.isPending && rules.data === undefined) {
    signInLines.push(
      <Skeleton
        as="span"
        className="inline-block h-3 w-52"
        key="rules-loading"
      />,
    );
  } else if (rules.data === undefined) {
    signInLines.push(
      'Could not check whether federation rules issue tokens for it.',
    );
  } else if (targeting.length > 0) {
    signInLines.push(
      `${plural(numbers, targeting.length, 'federation rule')} (${targeting
        .map((rule) => rule.name)
        .join(', ')}) ${
        targeting.length === 1 ? 'stops' : 'stop'
      } issuing tokens for it.`,
    );
  }
  if (linked > 0) {
    signInLines.push(
      `${plural(numbers, linked, 'linked identity', 'linked identities')} can no longer use it.`,
    );
  }
  return { lines: [keyLine, ...signInLines, ...traffic], live, linked };
}

export function TurnOffDialog({
  open,
  principal,
  requests,
  range,
  pending,
  error,
  onCancel,
  onConfirm,
}: {
  open: boolean;
  principal: Principal;
  requests: number | undefined;
  range: TimePreset;
  pending: boolean;
  error: string | undefined;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const impact = useImpact(principal, requests, range);
  return (
    <ImpactDialog
      open={open}
      title={`Turn off ${principal.name}?`}
      description="Keys, caps and routing are kept."
      stops={impact.lines}
      confirmLabel={`Turn off ${principal.name}`}
      pending={pending}
      error={error}
      onCancel={onCancel}
      onConfirm={onConfirm}
    />
  );
}

export function DeletePrincipalDialog({
  open,
  principal,
  requests,
  range,
  onCancel,
  onTurnOff,
  onDeleted,
}: {
  open: boolean;
  principal: Principal;
  requests: number | undefined;
  range: TimePreset;
  onCancel: () => void;
  onTurnOff: (() => void) | undefined;
  onDeleted: () => void;
}) {
  const numbers = useNumbers();
  const impact = useImpact(principal, requests, range);
  const remove = useDeletePrincipal();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  const router = usePluginChain(principal.id, 'router');
  const shape = usePluginChain(principal.id, 'shape');
  const steps =
    (router.data?.entries.length ?? 0) + (shape.data?.entries.length ?? 0);
  const stepsKnown = router.data !== undefined && shape.data !== undefined;
  const stepsPending = router.isLoading || shape.isLoading;

  return (
    <ImpactDialog
      open={open}
      title={`Delete ${principal.name}?`}
      stops={impact.lines}
      lost={[
        'The principal itself, its keys, caps and restrictions.',
        stepsPending ? (
          <span key="steps" data-testid="plugin-chain-count-skeleton">
            <Skeleton as="span" className="inline-block h-3 w-44" />
          </span>
        ) : stepsKnown ? (
          `Its routing: ${plural(numbers, steps, 'plugin step')}.`
        ) : (
          'Its routing and plugin steps.'
        ),
      ]}
      alternative={
        onTurnOff
          ? {
              label: 'Turn off instead',
              description: 'Turning it off keeps everything.',
              onSelect: () => {
                remove.reset();
                onTurnOff();
              },
            }
          : undefined
      }
      confirmLabel={`Delete ${principal.name}`}
      pending={remove.isPending}
      error={
        remove.error ? failureText('Not deleted', remove.error) : undefined
      }
      onCancel={() => {
        remove.reset();
        onCancel();
      }}
      onConfirm={() =>
        once(() =>
          remove.mutate(
            { id: principal.id, revision: principal.revision },
            {
              onSuccess: () => {
                toast.success(`${principal.name} deleted`);
                onDeleted();
              },
              onError: refresh,
            },
          ),
        )
      }
    />
  );
}
