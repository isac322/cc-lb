import { ChevronLeft, KeyRound } from 'lucide-react';
import { type ReactNode, useContext } from 'react';
import {
  type FederationSigningKey,
  type FederationSigningKeyStatus,
  isPermissionDenied,
} from '../../../lib/api';
import { StatusSentence } from '../../kit/StatusSentence';
import { DetailPane, DetailSection } from '../../ui/DetailPane';
import { SplitPaneContext } from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, Notice, StatusBadge } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { errorText } from './errors';
import { IdentityTable } from './IdentityTable';
import { SectionSkeleton } from './IssuerDetail';
import { CopyValue } from './parts';
import type { RiskyAction } from './RiskDialogs';
import { countOf } from './ruleWords';
import type { FederationData } from './useFederationData';

/** A titled pane for things that are not one object: no switch, no menu. */
export function PlainPane({
  id,
  title,
  status,
  onBack,
  children,
}: {
  id: string;
  title: string;
  status?: ReactNode;
  onBack: () => void;
  children: ReactNode;
}) {
  const panes = useContext(SplitPaneContext);
  return (
    <DetailPane
      data-testid="federation-detail-scroll"
      header={
        <header className="shrink-0 px-4 pt-4 pb-5 md:px-6 md:pt-6 lg:px-7">
          {panes?.sideBySide ? null : (
            <Button
              variant="ghost"
              className="-mt-2 mb-1 -ml-3 max-w-none !whitespace-nowrap"
              iconLeft={<ChevronLeft strokeWidth={1.75} />}
              onClick={onBack}
            >
              All identity providers
            </Button>
          )}
          <div className="flex min-h-11 items-center lg:min-h-8">
            <h2
              tabIndex={-1}
              data-detail-title={id}
              className="rounded-xs text-title-page text-text outline-none focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              {title}
            </h2>
          </div>
          {status ? <div className="mt-1.5">{status}</div> : null}
        </header>
      }
    >
      {children}
    </DetailPane>
  );
}

const KEY_STATES: Record<
  FederationSigningKeyStatus,
  { label: string; note: string }
> = {
  active: { label: 'Signing', note: 'Rotate first to retire this key' },
  verify_only: {
    label: 'Still accepted',
    note: 'Its older tokens still work',
  },
  retired: { label: 'Retired', note: 'Its tokens are refused' },
};

const KEY_ROW_CLASS =
  '@max-2xl:grid @max-2xl:h-auto @max-2xl:grid-cols-[minmax(0,1fr)_auto] @max-2xl:gap-x-4 @max-2xl:gap-y-1 @max-2xl:py-3';
const KEY_CELL_CLASS = '@max-2xl:!p-0';

function KeyChange({ signingKey }: { signingKey: FederationSigningKey }) {
  const { retired_at_unix_secs: retired, rotated_at_unix_secs: rotated } =
    signingKey;
  const at = retired ?? rotated;
  if (!at) return <EmptyValue label="Not changed" />;
  return (
    <>
      {retired ? 'Retired ' : 'Rotated '}
      <RelativeTime ts={at * 1000} compact />
    </>
  );
}

export function SigningKeysDetail({
  id,
  data,
  canRotate,
  canRetire,
  onBack,
  onRisk,
}: {
  id: string;
  data: FederationData;
  canRotate: boolean;
  canRetire: boolean;
  onBack: () => void;
  onRisk: (action: RiskyAction) => void;
}) {
  const { keysQuery } = data;
  const keys = keysQuery.data?.signing_keys;
  const count = (status: FederationSigningKeyStatus) =>
    keys?.filter((key) => key.status === status).length ?? 0;
  const old = count('verify_only');
  return (
    <PlainPane
      id={id}
      title="Signing keys"
      onBack={onBack}
      status={
        <StatusSentence
          parts={[
            {
              text: 'cc-lb signs the short-lived tokens it hands out after a sign-in with its own key.',
            },
            ...(old > 0
              ? [
                  {
                    text: `${countOf(old, 'older key')} ${old === 1 ? 'is' : 'are'} still accepted.`,
                  },
                ]
              : []),
          ]}
        />
      }
    >
      <DetailSection
        title="Keys"
        action={
          canRotate && keys && keys.length > 0 ? (
            <Button
              iconLeft={<KeyRound strokeWidth={1.75} />}
              disabled={keysQuery.isError}
              onClick={() => onRisk({ kind: 'rotate' })}
            >
              Rotate signing key
            </Button>
          ) : undefined
        }
      >
        {isPermissionDenied(keysQuery.error) ? (
          <PermissionState headingLevel={4} />
        ) : keysQuery.isError ? (
          <Notice
            tone="danger"
            title="Could not load the signing keys"
            action={
              <Button onClick={() => void keysQuery.refetch()}>Retry</Button>
            }
          >
            {errorText(keysQuery.error, 'The server did not answer.')}
          </Notice>
        ) : !keys ? (
          <SectionSkeleton label="Loading signing keys" />
        ) : keys.length === 0 ? (
          <EmptyState
            headingLevel={4}
            title="No signing key yet"
            description={
              canRotate
                ? 'cc-lb creates one at the first sign-in. You can also create it now.'
                : 'cc-lb creates one at the first sign-in. Your role cannot create it earlier.'
            }
            action={
              <Button
                disabled={!canRotate}
                onClick={() => onRisk({ kind: 'rotate' })}
              >
                Create signing key
              </Button>
            }
          />
        ) : (
          <div className="@container">
            <Table className="@max-2xl:block">
              <TableHead sticky={false} className="@max-2xl:hidden">
                <TableRow dense>
                  <TableHeadCell>State</TableHeadCell>
                  <TableHeadCell>Key ID</TableHeadCell>
                  <TableHeadCell>Created</TableHeadCell>
                  <TableHeadCell>Last change</TableHeadCell>
                  <TableHeadCell>
                    <span className="sr-only">Actions</span>
                  </TableHeadCell>
                </TableRow>
              </TableHead>
              <tbody className="@max-2xl:block">
                {keys.map((key) => {
                  const state = KEY_STATES[key.status];
                  return (
                    <TableRow key={key.kid} className={KEY_ROW_CLASS}>
                      <TableCell className={KEY_CELL_CLASS}>
                        <StatusBadge
                          tone={key.status === 'active' ? 'ok' : 'neutral'}
                          label={
                            <span
                              className={
                                key.status === 'active'
                                  ? 'font-medium text-text'
                                  : undefined
                              }
                            >
                              {state.label}
                            </span>
                          }
                        />
                        <span className="block text-caption text-text-faint">
                          {key.status === 'verify_only' && !canRetire
                            ? 'Your role cannot retire it'
                            : key.status === 'active' && !canRotate
                              ? 'Your role cannot rotate it'
                              : state.note}
                        </span>
                      </TableCell>
                      <TableCell
                        className={`${KEY_CELL_CLASS} @max-2xl:col-span-2`}
                      >
                        <CopyValue
                          value={key.kid}
                          label={`key ID ${key.kid}`}
                          className="@2xl:whitespace-nowrap"
                        />
                        <span className="block text-caption text-text-faint">
                          {key.algorithm} (Ed25519)
                        </span>
                      </TableCell>
                      <TableCell
                        className={`${KEY_CELL_CLASS} whitespace-nowrap text-text-muted @max-2xl:col-span-2`}
                      >
                        <span className="@2xl:hidden">Created </span>
                        <RelativeTime
                          ts={key.created_at_unix_secs * 1000}
                          compact
                        />
                      </TableCell>
                      <TableCell
                        className={`${KEY_CELL_CLASS} whitespace-nowrap text-text-muted @max-2xl:col-span-2 ${
                          key.rotated_at_unix_secs || key.retired_at_unix_secs
                            ? ''
                            : '@max-2xl:hidden'
                        }`}
                      >
                        <KeyChange signingKey={key} />
                      </TableCell>
                      <TableCell
                        className={`${KEY_CELL_CLASS} text-right @max-2xl:col-start-2 @max-2xl:row-start-1`}
                      >
                        {key.status === 'verify_only' ? (
                          <Button
                            variant="danger"
                            className="-mr-3 max-w-none"
                            aria-label={`Retire key ${key.kid}`}
                            disabled={!canRetire}
                            onClick={() => onRisk({ kind: 'retire', key })}
                          >
                            Retire
                          </Button>
                        ) : null}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </tbody>
            </Table>
          </div>
        )}
      </DetailSection>
    </PlainPane>
  );
}

export function UnmatchedDetail({
  id,
  data,
  canUnlink,
  onBack,
  onRisk,
}: {
  id: string;
  data: FederationData;
  canUnlink: boolean;
  onBack: () => void;
  onRisk: (action: RiskyAction) => void;
}) {
  return (
    <PlainPane
      id={id}
      title="Unmatched identities"
      onBack={onBack}
      status={
        <StatusSentence
          parts={[
            {
              text: 'They signed in through an address that no identity provider here has now, usually because it was changed or deleted. Unlink the ones you no longer need.',
            },
            ...(data.identitiesCapped
              ? [{ text: 'From the 200 latest identities.' }]
              : []),
          ]}
        />
      }
    >
      {data.unmatched.length === 0 ? (
        <EmptyState
          title="Nothing to clean up"
          description="Every identity belongs to an identity provider."
        />
      ) : (
        <IdentityTable
          identities={data.unmatched}
          nowUnixSecs={data.nowUnixSecs}
          principalNames={data.principalNames}
          extra={{ label: 'Address', render: ({ authority }) => authority }}
          canUnlink={canUnlink}
          onUnlink={(identity) => onRisk({ kind: 'unlink', identity })}
        />
      )}
    </PlainPane>
  );
}
