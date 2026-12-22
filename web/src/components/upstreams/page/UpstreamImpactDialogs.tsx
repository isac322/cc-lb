import { useMemo } from 'react';
import {
  capabilitiesOf,
  PROVIDER_LABELS,
  providerOf,
  upstreamAuthMode,
} from '../../../lib/providers';
import {
  getRecentEventsCursor,
  type Upstream,
  usePrincipals,
  useRecentEventsPage,
  useUpstreams,
} from '../../../lib/queries';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { RelativeTime } from '../../ui/RelativeTime';

export type RiskyAction = 'turn-off' | 'delete';

const NAMED = 3;

function nameList(names: readonly string[]): string {
  const more = names.length - NAMED;
  return more > 0
    ? `${names.slice(0, NAMED).join(', ')} and ${more} more`
    : names.join(', ');
}

function LastRequest({ upstreamId }: { upstreamId: string }) {
  const recent = useRecentEventsPage(
    { upstream_id: upstreamId },
    { kind: 'initial', limit: 1 },
  );
  const [event] = recent.data?.events ?? [];
  const at = event && getRecentEventsCursor(event)?.ts_ms;
  if (recent.isPending) return 'Looking up the last request.';
  if (at) {
    return (
      <>
        It last served a request <RelativeTime ts={at} />.
      </>
    );
  }
  return recent.isError
    ? 'The last request could not be loaded.'
    : 'No request is recorded for it.';
}

function credentialLost(upstream: Upstream): string {
  if (upstream.credential_mode === 'wif') {
    return 'Its workload identity settings.';
  }
  switch (upstreamAuthMode(upstream.kind)) {
    case 'subscription':
      return 'The saved sign-in. Adding the account again needs a new sign-in.';
    case 'google_credential':
      return 'The saved Google credential.';
    default:
      return 'The saved API key.';
  }
}

/** Asks before an upstream stops serving, for now or for good. */
export function UpstreamImpactDialog({
  upstream,
  action,
  pending,
  error,
  onTurnOff,
  onDelete,
  onCancel,
}: {
  upstream: Upstream;
  action: RiskyAction | null;
  pending: boolean;
  error: Error | null;
  onTurnOff: () => void;
  onDelete: () => void;
  onCancel: () => void;
}) {
  const provider = providerOf(upstream.kind);
  const inventory = useUpstreams();
  const principals = usePrincipals(action !== null);
  const others = useMemo(() => {
    const on = (inventory.data?.upstreams ?? []).filter(
      (other) => other.enabled && other.id !== upstream.id,
    );
    return {
      total: on.length,
      provider: on.filter((other) => providerOf(other.kind) === provider)
        .length,
    };
  }, [inventory.data, provider, upstream.id]);
  const bound = useMemo(
    () =>
      (principals.data?.principals ?? []).filter(
        (principal) =>
          principal.allowed_upstreams.length === 1 &&
          principal.allowed_upstreams[0] === upstream.id,
      ),
    [principals.data, upstream.id],
  );

  const label = PROVIDER_LABELS[provider];
  const deleting = action === 'delete';
  const links = upstream.links ?? [];
  const pool =
    others.total === 0
      ? 'No other upstream is turned on. Every request fails until one is.'
      : others.provider === 0
        ? `No other ${label} upstream is turned on, so requests for ${label} models fail.`
        : `New requests go to the ${others.provider} other ${label} ${others.provider === 1 ? 'upstream that is' : 'upstreams that are'} turned on.`;
  const stops = [
    ...(upstream.enabled
      ? [
          <span key="pool" data-testid="upstream-disable-pool-impact">
            {pool}
          </span>,
        ]
      : ['It is turned off already, so no traffic stops.']),
    ...(principals.isPending
      ? ['Checking which principals depend on it.']
      : principals.isError
        ? ['Principals could not be checked for a restriction to it.']
        : bound.length > 0
          ? [
              `${bound.length} ${bound.length === 1 ? 'principal may' : 'principals may'} use only this upstream and will get errors: ${nameList(bound.map((principal) => principal.name))}.`,
            ]
          : ['No principal is limited to only this upstream.']),
    ...(upstream.enabled &&
    capabilitiesOf(upstream.kind).warmup &&
    upstream.warmup_enabled
      ? ['Its scheduled warm-up is turned off too.']
      : []),
    ...(action ? [<LastRequest key="last" upstreamId={upstream.id} />] : []),
  ];
  const lost = deleting
    ? [
        credentialLost(upstream),
        ...(links.length > 0
          ? [
              `Its ${links.length === 1 ? 'link' : `${links.length} links`} to ${nameList(links.map((link) => link.peer_name))}. The linked ${links.length === 1 ? 'upstream stays' : 'upstreams stay'}.`,
            ]
          : []),
      ]
    : [];
  return (
    <ImpactDialog
      open={action !== null}
      title={
        deleting ? `Delete ${upstream.name}?` : `Turn off ${upstream.name}?`
      }
      stops={stops}
      lost={lost}
      alternative={
        deleting && upstream.enabled
          ? {
              label: 'Turn off instead',
              description:
                'Turning it off stops traffic too, and you can turn it on again.',
              onSelect: onTurnOff,
            }
          : undefined
      }
      confirmLabel={
        deleting ? `Delete ${upstream.name}` : `Turn off ${upstream.name}`
      }
      tone="danger"
      pending={pending}
      error={error?.message}
      onConfirm={deleting ? onDelete : onTurnOff}
      onCancel={onCancel}
    />
  );
}
