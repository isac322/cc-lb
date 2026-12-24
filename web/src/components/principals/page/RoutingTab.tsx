import { Link, useLocation, useNavigate } from '@tanstack/react-router';
import { ArrowUpRight } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useOrdinaryPermission } from '../../../lib/authSession';
import type { Principal } from '../../../lib/queries';
import { PRINCIPAL_ROUTER_ANCHOR } from '../../../lib/requestErrorCodes';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { Button, SECTION_LINK_CLASS, Skeleton } from '../../ui/primitives';
import {
  compatValueLabel,
  FIELDS,
  openaiCompatSummary,
} from '../openai-oauth-compat/fields';
import { OpenaiOauthCompatDrawer } from '../openai-oauth-compat/OpenaiOauthCompatDrawer';
import type { RouterPreference } from '../routing/model';
import { RoutingDrawer } from '../routing/RoutingDrawer';
import { useRoutingSummary } from '../routing/useRoutingSummary';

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

/** How an upstream is picked and what is changed on the way. */
export function RoutingTab({
  principal,
  routerPreference,
  supportsCompat,
}: {
  principal: Principal;
  routerPreference: RouterPreference;
  supportsCompat: boolean;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('principals:update');
  const canRoute = canEdit || can('plugin_chains:update');
  const routing = useRoutingSummary(principal.id, routerPreference);
  const hash = useLocation({ select: (location) => location.hash }).replace(
    /^#/,
    '',
  );
  const navigate = useNavigate();
  const [drawer, setDrawer] = useState<'routing' | 'compat' | null>(null);

  // Arriving from a refused request: open what can fix it.
  useEffect(() => {
    if (hash === PRINCIPAL_ROUTER_ANCHOR && canRoute) {
      setDrawer('routing');
      // The address is used up, so the same link works again.
      void navigate({
        to: '.',
        search: true,
        hash: '',
        replace: true,
        resetScroll: false,
      });
    }
  }, [hash, canRoute, navigate]);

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
        title="Request handling"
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
        preference={routerPreference}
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
    </>
  );
}
