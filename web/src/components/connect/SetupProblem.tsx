import { Link } from '@tanstack/react-router';
import { PermissionState } from '../ui/PermissionState';
import { Button, buttonClassName, Notice } from '../ui/primitives';
import type { ConnectSetup } from './useConnectSetup';

const TEXT_LINK_CLASS =
  'touch-target rounded-xs text-accent-text underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** What a link brought along that the reader should know before copying. */
export function LinkNotices({ setup }: { setup: ConnectSetup }) {
  return (
    <>
      {setup.linkedHosts.length > 0 ? (
        <Notice
          tone="warning"
          title={`This link uses ${setup.linkedHosts.join(' and ')}, not this server’s address`}
          action={
            <Button onClick={setup.useServerAddress}>
              Use this server’s address
            </Button>
          }
        />
      ) : null}
      {setup.linkOutdated ? (
        <Notice
          tone="warning"
          title={`This link names ${setup.linkOutdated} that is no longer available`}
        />
      ) : null}
    </>
  );
}

/** What the server is missing before the chosen sign-in can work. */
export function SetupProblem({
  setup,
  onUseFederation,
}: {
  setup: ConnectSetup;
  onUseFederation: () => void;
}) {
  switch (setup.problem) {
    case null:
      return null;
    case 'federation-denied':
      return <PermissionState />;
    case 'not-loaded':
      return (
        <Notice
          tone="danger"
          title="Could not load sign-in settings"
          action={<Button onClick={setup.retry}>Retry</Button>}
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
          to connect clients.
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
