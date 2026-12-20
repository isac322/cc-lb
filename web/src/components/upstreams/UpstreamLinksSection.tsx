import { Button as SdkButton } from '@ui-sdk/react/button';
import { ArrowUpRight, Link2, Plus, Unlink } from 'lucide-react';
import { useMemo, useState } from 'react';
import { toast } from 'sonner';
import type { Upstream, UpstreamLink } from '../../lib/api';
import {
  PROVIDER_LABELS,
  providerOf,
  upstreamAuthMode,
} from '../../lib/providers';
import {
  useCreateUpstreamLink,
  useDeleteUpstreamLink,
} from '../../lib/queries';
import { DetailSection } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, Notice } from '../ui/primitives';
import { Select } from '../ui/Select';

function peerModeLabel(link: UpstreamLink): string {
  if (link.peer_credential_mode === 'wif') return 'WIF';
  if (link.peer_kind === 'vertex_credential') return 'Vertex';
  if (link.peer_kind === 'vertex_api_key') return 'Vertex key';
  if (upstreamAuthMode(link.peer_kind) === 'subscription')
    return 'Subscription';
  return 'API key';
}

export function UpstreamLinksSection({
  upstream,
  allUpstreams,
  canUpdate,
  canCreate,
  wifRuntimeEnabled = false,
  hasCompatibleWifIdentity = false,
  pickerOpenControlled,
  onPickerOpenChange,
  onSelectUpstream,
  onCreateAndLinkWif,
  onCreateAndLinkApiKey,
}: {
  upstream: Upstream;
  allUpstreams: readonly Upstream[];
  canUpdate: boolean;
  canCreate: boolean;
  wifRuntimeEnabled?: boolean;
  hasCompatibleWifIdentity?: boolean;
  pickerOpenControlled?: boolean;
  onPickerOpenChange?: (open: boolean) => void;
  onSelectUpstream: (id: string) => void;
  onCreateAndLinkWif: (source: Upstream) => void;
  onCreateAndLinkApiKey?: (source: Upstream) => void;
}) {
  const isSubscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const provider = providerOf(upstream.kind);
  const links = upstream.links ?? [];
  const createLink = useCreateUpstreamLink();
  const deleteLink = useDeleteUpstreamLink();

  const [ownPickerOpen, setOwnPickerOpen] = useState(false);
  const pickerOpen = pickerOpenControlled ?? ownPickerOpen;
  const setPickerOpen = (next: boolean | ((prev: boolean) => boolean)) => {
    const resolved = typeof next === 'function' ? next(pickerOpen) : next;
    setOwnPickerOpen(resolved);
    onPickerOpenChange?.(resolved);
  };
  const [selectedTargetId, setSelectedTargetId] = useState('');
  const [linkError, setLinkError] = useState<string | null>(null);

  const relevantLinks = useMemo(
    () =>
      isSubscription
        ? links.filter((link) => link.direction === 'outgoing')
        : links.filter((link) => link.direction === 'incoming'),
    [isSubscription, links],
  );

  const linkedPeerIds = useMemo(
    () => new Set(relevantLinks.map((link) => link.peer_id)),
    [relevantLinks],
  );

  const candidateOptions = useMemo(() => {
    if (!isSubscription) return [];
    return allUpstreams
      .filter(
        (item) =>
          item.id !== upstream.id &&
          !linkedPeerIds.has(item.id) &&
          upstreamAuthMode(item.kind) !== 'subscription' &&
          providerOf(item.kind) === provider,
      )
      .map((item) => ({
        value: item.id,
        label:
          item.credential_mode === 'wif' ? `${item.name} · WIF` : item.name,
      }));
  }, [allUpstreams, isSubscription, linkedPeerIds, provider, upstream.id]);

  // Exception-first: hide when unlinked (subscriptions surface a quiet header CTA instead).
  if (relevantLinks.length === 0 && !(isSubscription && pickerOpen)) {
    return null;
  }

  const effectiveTargetId = candidateOptions.some(
    (opt) => opt.value === selectedTargetId,
  )
    ? selectedTargetId
    : (candidateOptions[0]?.value ?? '');

  const handleLinkExisting = async () => {
    if (!effectiveTargetId || createLink.isPending) return;
    setLinkError(null);
    try {
      const created = await createLink.mutateAsync({
        sourceId: upstream.id,
        body: {
          target_upstream_id: effectiveTargetId,
          relation: 'subscription_credits',
        },
      });
      toast.success(`Linked ${created.peer_name}`);
      setSelectedTargetId('');
      setPickerOpen(false);
    } catch (err) {
      setLinkError(
        err instanceof Error ? err.message : 'Could not link upstream.',
      );
    }
  };

  const handleUnlink = async (link: UpstreamLink) => {
    if (deleteLink.isPending) return;
    setLinkError(null);
    try {
      await deleteLink.mutateAsync({
        id: upstream.id,
        peerId: link.peer_id,
        relation: link.relation,
      });
      toast.success(`Unlinked ${link.peer_name}`);
    } catch (err) {
      setLinkError(
        err instanceof Error ? err.message : 'Could not unlink upstream.',
      );
    }
  };

  const busy = createLink.isPending || deleteLink.isPending;
  const canCreateWif =
    canCreate &&
    provider !== 'xai' &&
    wifRuntimeEnabled &&
    hasCompatibleWifIdentity;

  return (
    <DetailSection
      span="full"
      title={isSubscription ? 'Linked API credits' : 'Linked subscription'}
      titleAddon={
        isSubscription ? (
          <HelpIcon
            tone="help"
            label="About linked API credits"
            text="Links this subscription to independent API key, Vertex, or WIF upstreams funded by its credits without coupling routing or failover."
          />
        ) : undefined
      }
      action={
        isSubscription && canUpdate ? (
          <Button
            size="sm"
            variant="secondary"
            iconLeft={<Link2 />}
            data-testid="link-api-credits-btn"
            disabled={busy}
            onClick={() => {
              setLinkError(null);
              setPickerOpen((prev) => !prev);
            }}
          >
            Link API credits
          </Button>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-2.5">
        {linkError ? (
          <Notice tone="danger" role="alert">
            {linkError}
          </Notice>
        ) : null}

        {isSubscription && pickerOpen ? (
          <div
            className="flex flex-col gap-2.5 rounded-sm border border-subtle bg-bg-sub p-3"
            data-testid="link-api-credits-panel"
          >
            {candidateOptions.length > 0 ? (
              <div className="flex flex-wrap items-center gap-2">
                <div className="min-w-48 flex-1">
                  <Select
                    aria-label="Credit upstream to link"
                    value={effectiveTargetId}
                    options={candidateOptions}
                    disabled={busy}
                    className="w-full"
                    onChange={(next) => setSelectedTargetId(next)}
                  />
                </div>
                <Button
                  size="sm"
                  variant="primary"
                  loading={createLink.isPending}
                  disabled={!effectiveTargetId || busy}
                  data-testid="confirm-link-upstream-btn"
                  onClick={() => void handleLinkExisting()}
                >
                  Link
                </Button>
              </div>
            ) : (
              <div className="text-caption text-text-muted">
                No unlinked {PROVIDER_LABELS[provider]} API key, Vertex, or WIF
                upstreams exist yet.
              </div>
            )}

            {canCreate ? (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-subtle pt-2.5">
                <span className="text-caption text-text-muted">
                  {canCreateWif
                    ? 'Set up a new credit upstream and link it automatically.'
                    : `Create a new ${PROVIDER_LABELS[provider]} API key${provider === 'gemini' ? ' or Vertex' : ''} upstream and link it.`}
                </span>
                <div className="flex flex-wrap items-center gap-1.5">
                  {onCreateAndLinkApiKey ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={busy}
                      data-testid="create-and-link-apikey-btn"
                      onClick={() => {
                        setPickerOpen(false);
                        onCreateAndLinkApiKey(upstream);
                      }}
                    >
                      New API key{provider === 'gemini' ? ' / Vertex' : ''}{' '}
                      &amp; link
                    </Button>
                  ) : null}
                  {canCreateWif ? (
                    <Button
                      size="sm"
                      variant="secondary"
                      iconLeft={<Plus />}
                      disabled={busy}
                      data-testid="create-and-link-wif-btn"
                      onClick={() => {
                        setPickerOpen(false);
                        onCreateAndLinkWif(upstream);
                      }}
                    >
                      Connect new {PROVIDER_LABELS[provider]} WIF &amp; link
                    </Button>
                  ) : null}
                </div>
              </div>
            ) : null}
          </div>
        ) : null}

        {relevantLinks.length === 0 ? (
          <div className="well px-3 py-2 text-caption text-text-muted">
            No API credit upstreams linked yet.
          </div>
        ) : (
          <div className="flex flex-col gap-1.5">
            {relevantLinks.map((link) => (
              <div
                key={`${link.direction}:${link.peer_id}:${link.relation}`}
                className="flex min-w-0 items-center justify-between gap-2 rounded-sm border border-subtle bg-bg-sub px-3 py-2"
              >
                <SdkButton
                  type="button"
                  data-testid={`upstream-link-jump-${link.peer_id}`}
                  onClick={() => {
                    onSelectUpstream(link.peer_id);
                  }}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                >
                  <ProviderLogo
                    provider={providerOf(link.peer_kind)}
                    size={16}
                  />
                  <span className="truncate text-body-sm font-medium text-text">
                    {link.peer_name}
                  </span>
                  <span className="shrink-0 text-caption text-text-faint">
                    {peerModeLabel(link)}
                  </span>
                  {!link.peer_enabled ? (
                    <span className="shrink-0 text-caption text-text-faint">
                      · Disabled
                    </span>
                  ) : null}
                  <ArrowUpRight
                    className="size-3.5 shrink-0 text-text-faint"
                    aria-hidden="true"
                  />
                </SdkButton>
                {canUpdate ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    iconLeft={<Unlink />}
                    disabled={busy}
                    data-testid={`upstream-unlink-${link.peer_id}`}
                    onClick={() => void handleUnlink(link)}
                  >
                    Unlink
                  </Button>
                ) : null}
              </div>
            ))}
          </div>
        )}
      </div>
    </DetailSection>
  );
}
