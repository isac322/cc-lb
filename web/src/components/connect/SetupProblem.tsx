import { Link } from '@tanstack/react-router';
import { Fragment } from 'react';
import { LoadFailure } from '../ui/LoadFailure';
import { Button, buttonClassName, Notice } from '../ui/primitives';
import type { ConnectSetup } from './useConnectSetup';

const TEXT_LINK_CLASS =
  'touch-target rounded-xs text-accent-text underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** What a link brought along that the reader should know before copying. */
export function LinkNotices({
  setup,
  onDropValues,
  onDropUnusable,
}: {
  setup: ConnectSetup;
  onDropValues: () => void;
  onDropUnusable: () => void;
}) {
  const { linkValues, linkOutdated, linkUnusable } = setup;
  return (
    <>
      {linkValues.length > 0 ? (
        <Notice
          tone="warning"
          title={
            setup.linkAddress
              ? 'This link does not use this server’s address'
              : 'This link sets values of its own'
          }
          action={
            setup.canDropLinkValues ? (
              <Button onClick={onDropValues}>Use defaults</Button>
            ) : undefined
          }
        >
          <dl className="grid items-baseline grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
            {linkValues.map(({ name, value }) => (
              <Fragment key={name}>
                <dt>{name}</dt>
                <dd className="wrap-anywhere font-mono text-data text-text">
                  {value}
                </dd>
              </Fragment>
            ))}
          </dl>
        </Notice>
      ) : null}
      {linkOutdated ? (
        <Notice
          tone="warning"
          title={`This link names ${linkOutdated} that is no longer available`}
        />
      ) : null}
      {linkUnusable.length > 0 ? (
        <Notice
          tone="warning"
          title={`Not usable in this link: ${linkUnusable.join(', ')}`}
          action={<Button onClick={onDropUnusable}>Dismiss</Button>}
        />
      ) : null}
    </>
  );
}

/** What is missing before the chosen sign-in can work. */
export function SetupProblem({
  setup,
  onUseFederation,
  onEnterOrigin,
}: {
  setup: ConnectSetup;
  onUseFederation: () => void;
  onEnterOrigin: () => void;
}) {
  switch (setup.problem) {
    case null:
      return null;
    case 'federation-denied':
      return (
        <Notice tone="warning" title="Permission required">
          Your role cannot read identity providers.
        </Notice>
      );
    case 'address-denied':
      return (
        <Notice
          tone="warning"
          title="Permission required"
          action={<Button onClick={onEnterOrigin}>Enter proxy origin</Button>}
        >
          Your role cannot read the proxy address.
        </Notice>
      );
    case 'not-loaded':
      return (
        <LoadFailure
          what="sign-in settings"
          error={setup.error}
          onRetry={setup.retry}
        />
      );
    case 'federation-missing':
      return (
        <Notice
          tone="warning"
          title="Federation is not configured yet"
          action={
            <Link to="/federation" className={buttonClassName('secondary')}>
              Configure Federation
            </Link>
          }
        >
          Requires at least one enabled identity provider and mapping rule.
        </Notice>
      );
    case 'rule-missing':
      return (
        <Notice
          tone="warning"
          title="This identity provider has no enabled mapping rule"
        >
          Enable or create a mapping rule for{' '}
          <span className="font-medium">
            {setup.issuer?.name ?? 'this provider'}
          </span>{' '}
          in{' '}
          <Link to="/federation" className={TEXT_LINK_CLASS}>
            Federation
          </Link>{' '}
          before users authenticate (requests without a matching enabled rule
          are rejected with 403).
        </Notice>
      );
    case 'keys-off':
      return (
        <Notice
          tone="warning"
          title="Static proxy keys are disabled"
          action={
            <div className="flex flex-wrap items-center gap-2">
              <Button onClick={onUseFederation}>Use Federation</Button>
              <Link
                to="/settings"
                search={{
                  category: 'identity',
                  field: 'proxy_keys.disabled',
                  q: undefined,
                }}
                className={buttonClassName('ghost')}
              >
                Open Settings
              </Link>
            </div>
          }
        >
          Server configuration blocks static proxy-key authentication and new
          key issuance (
          <code className="font-mono text-data">
            proxy_keys.disabled = true
          </code>
          ). Existing keys are preserved without being revoked. Use Federation
          to connect tools.
        </Notice>
      );
    case 'principal-missing':
      return (
        <Notice tone="warning" title="No principal exists yet">
          Create a principal and issue its first proxy key in{' '}
          <Link to="/principals" className={TEXT_LINK_CLASS}>
            Principals
          </Link>{' '}
          before running the setup prompt.
        </Notice>
      );
  }
}
