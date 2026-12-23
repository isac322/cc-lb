import { Link, useLocation } from '@tanstack/react-router';
import { ArrowUpRight } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { usePreviewVariant } from '../../../lib/previewVariants';
import { type Principal, useUpstreams } from '../../../lib/queries';
import {
  PRINCIPAL_LIMITS_ANCHOR,
  PRINCIPAL_ROUTER_ANCHOR,
} from '../../../lib/requestErrorCodes';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { Button, SECTION_LINK_CLASS, Skeleton } from '../../ui/primitives';
import { CacheKeepalivePolicyRow } from '../cache-keepalive/CacheKeepalivePolicyRow';
import {
  compatValueLabel,
  FIELDS,
  openaiCompatSummary,
} from '../openai-oauth-compat/fields';
import { OpenaiOauthCompatDrawer } from '../openai-oauth-compat/OpenaiOauthCompatDrawer';
import { RoutingDrawer } from '../routing/RoutingDrawer';
import { useRoutingSummary } from '../routing/useRoutingSummary';
import { CapsEditor, ModelsEditor, UpstreamsEditor } from './AccessEditors';
import { capRange, capSentence } from './model';
import { NameList, upstreamCondition } from './NameList';
import { RecordedUse } from './RecordedUse';

type Editing = 'models' | 'upstreams' | 'caps' | null;

function compatNote(principal: Principal): string | undefined {
  const overrides = FIELDS.flatMap((field) => {
    const value = principal.openai_oauth_compat?.[field.key];
    return value == null
      ? []
      : [`${field.label}: ${compatValueLabel(String(value)).toLowerCase()}`];
  });
  if (overrides.length === 0) return undefined;
  const rest = overrides.length - 3;
  return `${overrides.slice(0, 3).join('; ')}${rest > 0 ? `; ${rest} more` : ''}`;
}

export function PolicyTab({
  principal,
  supportsKeepalive,
  supportsSubscriptions,
  supportsCompat,
}: {
  principal: Principal;
  supportsKeepalive: boolean;
  supportsSubscriptions: boolean;
  supportsCompat: boolean;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('principals:update');
  const canRoute = canEdit || can('plugin_chains:update');
  const paged = usePreviewVariant('detail') === 'page';
  const inventory = useUpstreams();
  const { byId: states } = useUpstreamStates();
  const routing = useRoutingSummary(principal.id);
  const hash = useLocation({ select: (location) => location.hash }).replace(
    /^#/,
    '',
  );
  const [editing, setEditing] = useState<Editing>(null);
  const [dirty, setDirty] = useState(false);
  const [drawer, setDrawer] = useState<'routing' | 'compat' | null>(null);
  const guard = useDirtyGuard({
    dirty,
    onDiscard: () => setEditing(null),
    // As one page the editor stays mounted while the section changes.
    searchKeys: paged ? ['selectedId'] : ['selectedId', 'view'],
  });

  // Arriving from a refused request: go to the row that can fix it.
  useEffect(() => {
    if (hash === PRINCIPAL_LIMITS_ANCHOR) {
      if (canEdit) setEditing('caps');
    } else if (hash === PRINCIPAL_ROUTER_ANCHOR) {
      if (canRoute) setDrawer('routing');
    } else {
      return;
    }
    const row = document.getElementById(hash);
    row?.scrollIntoView({ block: 'center' });
  }, [hash, canEdit, canRoute]);

  const edit = (next: Exclude<Editing, null>) =>
    canEdit ? () => guard.guardClose(() => setEditing(next)) : undefined;
  const editor = {
    principal,
    onDirty: setDirty,
    onCancel: () => setEditing(null),
    onSaved: () => setEditing(null),
  };

  const upstreams = principal.allowed_upstreams.map((id) => {
    const upstream = inventory.data?.upstreams.find((item) => item.id === id);
    return {
      key: id,
      name:
        upstream?.name ??
        (inventory.data === undefined ? id : `Removed upstream ${id}`),
      condition: upstreamCondition(states.get(id)),
    };
  });
  const routingValue = (value: string) =>
    routing.state === 'ready' ? (
      value
    ) : routing.state === 'loading' ? (
      <Skeleton as="span" className="inline-block h-4 w-48" />
    ) : routing.state === 'denied' ? (
      <span className="font-normal text-text-muted">
        Your role cannot see the routing
      </span>
    ) : (
      <span className="font-normal text-warn-text">Could not be loaded</span>
    );
  const openRouting =
    canRoute && routing.state === 'ready'
      ? () => setDrawer('routing')
      : undefined;

  return (
    <>
      <DetailSection
        title="What it may use"
        description={canEdit ? undefined : 'your role can only view this'}
      >
        <div className="border-t border-subtle">
          <ValueRow
            label="Models"
            value={
              principal.allowed_models.length === 0 ? (
                'Any model'
              ) : (
                <NameList
                  items={principal.allowed_models.map((name) => ({
                    key: name,
                    name,
                  }))}
                />
              )
            }
            editLabel="Edit the models it can use"
            onEdit={edit('models')}
            editor={
              editing === 'models' ? <ModelsEditor {...editor} /> : undefined
            }
          />
          <ValueRow
            label="Upstreams"
            value={
              upstreams.length === 0 ? (
                'All upstreams'
              ) : (
                <NameList items={upstreams} />
              )
            }
            editLabel="Edit the upstreams it runs on"
            onEdit={edit('upstreams')}
            editor={
              editing === 'upstreams' ? (
                <UpstreamsEditor {...editor} />
              ) : undefined
            }
          />
          <ValueRow
            id={PRINCIPAL_LIMITS_ANCHOR}
            label="Caps"
            value={
              principal.default_limits.length === 0 ? (
                'None'
              ) : (
                <ul className="flex flex-col gap-0.5">
                  {principal.default_limits.map((cap, index) => {
                    const range = capRange(cap);
                    return (
                      <li
                        // biome-ignore lint/suspicious/noArrayIndexKey: caps have no identity of their own.
                        key={index}
                        className="flex flex-wrap items-baseline gap-x-3"
                      >
                        {capSentence(cap)}
                        {range ? (
                          <span className="text-body-sm font-normal text-text-muted">
                            <RecordedUse
                              cap={cap}
                              range={range}
                              principalId={principal.id}
                            />
                          </span>
                        ) : null}
                      </li>
                    );
                  })}
                </ul>
              )
            }
            note={
              principal.default_limits.length > 0 && editing !== 'caps'
                ? 'Counted for each proxy key. Recorded use is the total of all keys.'
                : undefined
            }
            editLabel="Edit caps"
            onEdit={edit('caps')}
            editor={editing === 'caps' ? <CapsEditor {...editor} /> : undefined}
          />
        </div>
      </DetailSection>
      <DetailSection
        title="How requests are handled"
        action={
          <Link
            to="/plugins"
            search={{ plugin: undefined, action: undefined, tab: 'defaults' }}
            className={SECTION_LINK_CLASS}
          >
            Defaults for new principals
            <ArrowUpRight
              aria-hidden="true"
              className="size-4"
              strokeWidth={1.75}
            />
          </Link>
        }
      >
        <div className="border-t border-subtle">
          <ValueRow
            id={PRINCIPAL_ROUTER_ANCHOR}
            label="Picks an upstream by"
            value={routingValue(routing.picks)}
            editLabel="Edit how it picks an upstream"
            onEdit={openRouting}
          />
          <ValueRow
            label="Changes requests"
            value={routingValue(routing.changes)}
            editLabel="Edit whether requests are changed"
            onEdit={openRouting}
          />
          {supportsKeepalive ? (
            <CacheKeepalivePolicyRow principal={principal} />
          ) : null}
          {supportsCompat ? (
            <ValueRow
              data-testid="openai-oauth-compat-summary-row"
              label="OpenAI compatibility"
              value={openaiCompatSummary(principal.openai_oauth_compat)}
              note={compatNote(principal)}
              editLabel="Edit OpenAI compatibility"
              onEdit={canEdit ? () => setDrawer('compat') : undefined}
            />
          ) : null}
        </div>
        {routing.state === 'error' ? (
          <Button className="self-start" onClick={routing.retry}>
            Retry loading the routing
          </Button>
        ) : null}
      </DetailSection>
      <RoutingDrawer
        principal={principal}
        showSubscriptionPreference={supportsSubscriptions}
        open={canRoute && drawer === 'routing'}
        onOpenChange={(open) => setDrawer(open ? 'routing' : null)}
      />
      {supportsCompat ? (
        <OpenaiOauthCompatDrawer
          principal={principal}
          open={canEdit && drawer === 'compat'}
          onOpenChange={(open) => setDrawer(open ? 'compat' : null)}
        />
      ) : null}
      <DirtyGuardDialog guard={guard} subject={principal.name} />
    </>
  );
}
