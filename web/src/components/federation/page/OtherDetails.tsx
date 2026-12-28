import { KeyRound } from 'lucide-react';
import type { ReactNode } from 'react';
import {
  type FederationSigningKey,
  type FederationSigningKeyStatus,
  isPermissionDenied,
} from '../../../lib/api';
import { StatusSentence } from '../../kit/StatusSentence';
import { DetailHeader, DetailPane, DetailSection } from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, StatusBadge } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { IdentityTable } from './IdentityTable';
import { SectionSkeleton } from './IssuerDetail';
import { CopyValue } from './parts';
import type { RiskyAction } from './RiskDialogs';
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
  return (
    <DetailPane
      data-testid="federation-detail-scroll"
      header={
        <DetailHeader
          backLabel="All identity providers"
          onBack={onBack}
          title={title}
          titleId="federation-detail-title"
          id={id}
          idLabel={title}
          statusSentence={status}
          menu={false}
        />
      }
    >
      {children}
    </DetailPane>
  );
}

const KEY_STATES: Record<FederationSigningKeyStatus, string> = {
  active: 'Signing',
  verify_only: 'Still accepted',
  retired: 'Retired',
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
      <RelativeTime ts={at * 1000} />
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
  return (
    <PlainPane id={id} title="Signing keys" onBack={onBack}>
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
          <LoadFailure
            what="the signing keys"
            error={keysQuery.error}
            onRetry={keysQuery.refetch}
            retrying={keysQuery.isFetching}
          />
        ) : !keys ? (
          <SectionSkeleton label="Loading signing keys" />
        ) : keys.length === 0 ? (
          <EmptyState
            headingLevel={4}
            title="No signing key yet"
            description="Created at the first sign-in."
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
                <tr>
                  <TableHeadCell>State</TableHeadCell>
                  <TableHeadCell>Key ID</TableHeadCell>
                  <TableHeadCell>Created</TableHeadCell>
                  <TableHeadCell>Last change</TableHeadCell>
                  <TableHeadCell>
                    <span className="sr-only">Actions</span>
                  </TableHeadCell>
                </tr>
              </TableHead>
              <tbody className="@max-2xl:block">
                {keys.map((key) => {
                  const blocked =
                    key.status === 'verify_only' && !canRetire
                      ? 'Your role cannot retire it'
                      : key.status === 'active' && !canRotate
                        ? 'Your role cannot rotate it'
                        : null;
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
                              {KEY_STATES[key.status]}
                            </span>
                          }
                        />
                        {blocked ? (
                          <span className="block text-caption text-text-faint">
                            {blocked}
                          </span>
                        ) : null}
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
                        <RelativeTime ts={key.created_at_unix_secs * 1000} />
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
              text: 'Their identity provider was changed or deleted.',
            },
            ...(data.identitiesCapped
              ? [{ text: 'From the 200 latest identities.' }]
              : []),
          ]}
        />
      }
    >
      {data.unmatched.length === 0 ? (
        <EmptyState title="Nothing to clean up" />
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
