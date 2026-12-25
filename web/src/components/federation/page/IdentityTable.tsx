import { Link } from '@tanstack/react-router';
import { Copy, Unlink, User } from 'lucide-react';
import { useState } from 'react';
import type { FederationExternalIdentity } from '../../../lib/api';
import { middleTruncate } from '../../../lib/federationRuleSummary';
import { formatAbsolute } from '../../../lib/locale';
import { useNumbers } from '../../../lib/numbers';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu } from '../../kit/OverflowMenu';
import { Button, cx, Hint } from '../../ui/primitives';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { Breakable } from './parts';
import { signInAgo } from './ruleWords';

const FIRST_ROWS = 25;

/** Below 42rem a row becomes name and time, then who it is outside cc-lb. */
const ROW_CLASS =
  '@max-2xl:grid @max-2xl:h-auto @max-2xl:grid-cols-[minmax(0,1fr)_auto_auto] @max-2xl:items-center @max-2xl:gap-x-3 @max-2xl:gap-y-0.5 @max-2xl:py-2.5';
const CELL_CLASS = '@max-2xl:!p-0';

/**
 * Who signed in, by principal. `extra` is one more column: the provider
 * address for unmatched identities, or the rule where there are several.
 */
export function IdentityTable({
  identities,
  nowUnixSecs,
  principalNames,
  extra,
  canUnlink,
  onUnlink,
}: {
  identities: readonly FederationExternalIdentity[];
  /** The page's clock, shared with the summary above the table. */
  nowUnixSecs: number;
  principalNames: ReadonlyMap<string, string>;
  extra?: {
    label: string;
    render: (identity: FederationExternalIdentity) => string;
  };
  canUnlink: boolean;
  onUnlink: (identity: FederationExternalIdentity) => void;
}) {
  const [all, setAll] = useState(false);
  const { copy } = useCopyButton();
  const { context, exact } = useNumbers();
  const rows = all ? identities : identities.slice(0, FIRST_ROWS);
  // With one more column, email and subject share theirs so neither breaks.
  const anyEmail = identities.some(({ email_snapshot }) => email_snapshot);
  const withEmail = anyEmail && !extra;
  const stacked = anyEmail && extra !== undefined;
  return (
    <div className="@container">
      <Table className="@max-2xl:block">
        <TableHead sticky={false} className="@max-2xl:hidden">
          <tr>
            <TableHeadCell>Principal</TableHeadCell>
            {withEmail ? <TableHeadCell>Email</TableHeadCell> : null}
            <TableHeadCell>
              {stacked ? 'Email and subject' : 'Subject'}
            </TableHeadCell>
            {extra ? <TableHeadCell>{extra.label}</TableHeadCell> : null}
            <TableHeadCell numeric>Last sign-in</TableHeadCell>
            <TableHeadCell>
              <span className="sr-only">Actions</span>
            </TableHeadCell>
          </tr>
        </TableHead>
        <tbody className="@max-2xl:block">
          {rows.map((identity) => {
            const name =
              principalNames.get(identity.principal_id) ??
              identity.principal_id;
            const extraText = extra?.render(identity);
            const subject = middleTruncate(identity.subject, 40, 16);
            return (
              <TableRow key={identity.id} className={ROW_CLASS}>
                <TableCell className={CELL_CLASS}>
                  <Link
                    to="/principals"
                    search={{ selectedId: identity.principal_id } as never}
                    className={cx(
                      'touch-target inline-flex min-h-6 items-center rounded-xs font-medium text-text [overflow-wrap:anywhere] hover:underline',
                      'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
                      // A normal name never breaks at a hyphen; the subject
                      // column gives way instead.
                      name.length <= 40 && '@2xl:whitespace-nowrap',
                    )}
                  >
                    {name}
                  </Link>
                </TableCell>
                {withEmail ? (
                  <TableCell
                    className={`${CELL_CLASS} text-text-muted [overflow-wrap:anywhere] @max-2xl:col-span-2 @max-2xl:row-start-2 @max-2xl:text-body-sm`}
                  >
                    {identity.email_snapshot ?? (
                      <span className="text-text-faint @max-2xl:hidden">
                        No email
                      </span>
                    )}
                  </TableCell>
                ) : null}
                <TableCell
                  title={
                    subject === identity.subject ? undefined : identity.subject
                  }
                  className={`${CELL_CLASS} text-text-muted [overflow-wrap:anywhere] @max-2xl:col-span-2 @max-2xl:row-start-3`}
                >
                  {stacked && identity.email_snapshot ? (
                    <span className="block @max-2xl:text-body-sm">
                      {identity.email_snapshot}
                    </span>
                  ) : null}
                  <span className="font-mono text-data">
                    <Breakable text={subject} />
                  </span>
                </TableCell>
                {extraText ? (
                  <TableCell
                    className={`${CELL_CLASS} text-text-muted [overflow-wrap:anywhere] @max-2xl:col-span-2 @max-2xl:row-start-4 @max-2xl:text-body-sm`}
                  >
                    <Breakable text={extraText} />
                  </TableCell>
                ) : extra ? (
                  <TableCell className={CELL_CLASS} />
                ) : null}
                <TableCell
                  numeric
                  className={`${CELL_CLASS} text-text-muted @max-2xl:col-start-2 @max-2xl:row-start-1 @max-2xl:text-body-sm`}
                >
                  <Hint
                    label={formatAbsolute(
                      new Date(identity.last_seen_unix_secs * 1000),
                      context.locale,
                      context.timeZone,
                    )}
                  >
                    <span className="cursor-help">
                      {signInAgo(
                        identity.last_seen_unix_secs,
                        nowUnixSecs,
                        context,
                      )}
                    </span>
                  </Hint>
                </TableCell>
                <TableCell
                  className={`${CELL_CLASS} w-11 text-right @max-2xl:col-start-3 @max-2xl:row-span-4 @max-2xl:row-start-1 @max-2xl:self-start`}
                >
                  <OverflowMenu
                    label={`More actions for ${name}`}
                    className="!bg-transparent hover:!bg-raise-2"
                    items={[
                      {
                        id: 'open',
                        label: 'Open principal',
                        icon: <User />,
                        to: {
                          to: '/principals',
                          search: {
                            selectedId: identity.principal_id,
                          } as never,
                        },
                      },
                      {
                        id: 'copy',
                        label: 'Copy subject',
                        icon: <Copy />,
                        onSelect: () => void copy(identity.subject, 'Subject'),
                      },
                      {
                        id: 'unlink',
                        label: 'Unlink from principal',
                        icon: <Unlink />,
                        tone: 'danger',
                        disabledReason: canUnlink
                          ? undefined
                          : 'Your role cannot unlink identities',
                        onSelect: () => onUnlink(identity),
                      },
                    ]}
                  />
                </TableCell>
              </TableRow>
            );
          })}
        </tbody>
      </Table>
      {identities.length > rows.length ? (
        <Button
          variant="ghost"
          className="mt-2 -ml-3"
          onClick={() => setAll(true)}
        >
          Show {exact(identities.length - rows.length)} more
        </Button>
      ) : null}
    </div>
  );
}
