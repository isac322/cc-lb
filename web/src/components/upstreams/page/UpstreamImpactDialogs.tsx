import { useMemo } from 'react';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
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
} from '../../../lib/queries';
import { isServing, type UpstreamState } from '../../../lib/upstreamState';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { RelativeTime } from '../../ui/RelativeTime';
import { type ServingImpact, servingImpact } from './servingImpact';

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

const are = (names: readonly string[]) => (names.length === 1 ? 'is' : 'are');

/** Where the provider's requests go once this upstream takes none. */
function poolSentences(impact: ServingImpact, label: string): string[] {
  const names = (states: readonly UpstreamState[]) =>
    states.map((state) => state.upstream.name);
  const serving = names(impact.serving);
  const unproven = names(impact.unproven);
  const notServing = names(impact.notServing);
  const full = names(
    impact.serving.filter((state) =>
      state.limits.some((limit) => limit.verdict.kind === 'full'),
    ),
  );
  const sentences: string[] = [];
  if (serving.length > 0) {
    sentences.push(
      `New requests go to ${serving.length} other ${label} ${serving.length === 1 ? 'upstream that is' : 'upstreams that are'} serving: ${nameList(serving)}.`,
    );
  } else if (unproven.length > 0) {
    sentences.push(
      `No other ${label} upstream is known to serve. Requests for ${label} models may fail.`,
    );
  } else {
    sentences.push(
      impact.otherProviderServes
        ? `No other ${label} upstream is serving. Requests for ${label} models will fail until one is.`
        : 'No other upstream is serving. Every request will fail until one is.',
    );
  }
  if (full.length > 0) {
    sentences.push(
      `${nameList(full)} ${full.length === 1 ? 'has' : 'have'} a full limit and may refuse requests.`,
    );
  }
  if (unproven.length > 0) {
    sentences.push(
      `${nameList(unproven)} ${are(unproven)} on, but it is not certain that requests get through.`,
    );
  }
  if (notServing.length > 0) {
    sentences.push(
      `${nameList(notServing)} ${are(notServing)} on but not serving.`,
    );
  }
  return sentences;
}

function principalSentences(
  impact: ServingImpact,
  label: string,
  servedUntilNow: boolean,
): string[] {
  const stranded = impact.strandedPrincipals.map(({ name }) => name);
  const losing = impact.losingProvider.map(({ name }) => name);
  const count = (names: readonly string[]) =>
    `${names.length} ${names.length === 1 ? 'principal' : 'principals'}`;
  if (stranded.length + losing.length === 0) {
    return ['No principal depends on this upstream alone.'];
  }
  return [
    ...(stranded.length > 0
      ? [
          `${count(stranded)} may use no other upstream that serves and ${servedUntilNow ? 'will get' : `${stranded.length === 1 ? 'gets' : 'get'}`} errors: ${nameList(stranded)}.`,
        ]
      : []),
    ...(losing.length > 0
      ? [
          `${count(losing)} may use no other ${label} upstream that serves, so ${losing.length === 1 ? 'its' : 'their'} requests for ${label} models ${servedUntilNow ? 'will fail' : 'fail'}: ${nameList(losing)}.`,
        ]
      : []),
  ];
}

/** Asks before an upstream stops serving, for now or for good. */
export function UpstreamImpactDialog({
  state,
  action,
  pending,
  error,
  onTurnOff,
  onDelete,
  onCancel,
}: {
  state: UpstreamState;
  action: RiskyAction | null;
  pending: boolean;
  error: Error | null;
  onTurnOff: () => void;
  onDelete: () => void;
  onCancel: () => void;
}) {
  const { upstream } = state;
  const provider = providerOf(upstream.kind);
  const { byId, billing } = useUpstreamStates();
  const principals = usePrincipals(action !== null);
  const impact = useMemo(
    () =>
      servingImpact(
        upstream.id,
        byId,
        principals.data?.principals ?? [],
        new Set(
          [billing.pending, billing.failed, billing.denied].flatMap((list) =>
            list.map(({ id }) => id),
          ),
        ),
      ),
    [upstream.id, byId, billing, principals.data],
  );

  const label = PROVIDER_LABELS[provider];
  const deleting = action === 'delete';
  const links = upstream.links ?? [];
  const serves = isServing(state) !== false;
  const stops = [
    ...(!upstream.enabled
      ? ['It is turned off already, so no traffic stops.']
      : !serves
        ? ['It is not serving now, so no traffic stops.']
        : poolSentences(impact, label).map((sentence, index) => (
            <span
              key={sentence}
              data-testid={
                index === 0 ? 'upstream-disable-pool-impact' : undefined
              }
            >
              {sentence}
            </span>
          ))),
    ...(principals.isPending
      ? ['Checking which principals depend on it.']
      : principals.isError
        ? ['Which principals depend on it could not be checked.']
        : principalSentences(impact, label, serves)),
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
