import { useQueryClient } from '@tanstack/react-query';
import { getRouteApi, Link } from '@tanstack/react-router';
import { Ban, Copy, KeyRound } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied, type KeyListResponse } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  qk,
  usePrincipalKeys,
  useRevokeKey,
  useStatus,
} from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { ImpactDialog } from '../../kit/ImpactDialog';
import { OverflowMenu } from '../../kit/OverflowMenu';
import { DetailSection } from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { CheckboxInput } from '../../ui/NativeControls';
import { PermissionState } from '../../ui/PermissionState';
import {
  Button,
  buttonClassName,
  cx,
  type DialogFinalFocusOption,
  Notice,
  SECTION_LINK_CLASS,
  SkeletonRow,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { IssueKeyDialog } from './IssueKeyDialog';
import { plural } from './model';
import { SignInSection } from './SignInSection';

type ProxyKey = KeyListResponse['keys'][number];

const route = getRouteApi('/principals');

/** How a key is told apart in a sentence: its label, then its last 4. */
function keyName(key: ProxyKey): string {
  const tail = key.last_4 ? `ends ${key.last_4}` : key.key_id;
  return key.label ? `${key.label} (${tail})` : `Key ${tail}`;
}

// Below 42rem of section width a row is name and action, then its facts.
const NARROW_HIDE = '@max-2xl:hidden';
const NARROW_FACT =
  '@max-2xl:order-3 @max-2xl:p-0! @max-2xl:text-left @max-2xl:text-body-sm';

export function KeysTab({
  principal,
  issueKey,
}: {
  principal: Principal;
  issueKey: boolean;
}) {
  return (
    <>
      <ProxyKeysSection principal={principal} openIssue={issueKey} />
      <SignInSection principal={principal} />
    </>
  );
}

export function ProxyKeysSection({
  principal,
  openIssue = false,
}: {
  principal: Principal;
  openIssue?: boolean;
}) {
  const can = useOrdinaryPermission();
  const canIssue = can('principal_keys:issue');
  const canRevoke = can('principal_keys:revoke');
  const numbers = useNumbers();
  const { copy } = useCopyButton();
  const navigate = route.useNavigate();
  const status = useStatus();
  const keysOff = status.data?.proxy_keys_disabled === true;
  const keys = usePrincipalKeys(principal.id);
  const [issueOpen, setIssueOpen] = useState(false);
  const [selecting, setSelecting] = useState(false);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [revoking, setRevoking] = useState<readonly ProxyKey[]>([]);
  /** The keys being revoked were ticked in the list, not chosen in a menu. */
  const fromSelection = useRef(false);
  const issueRef = useRef<HTMLButtonElement>(null);
  const selectRef = useRef<HTMLButtonElement>(null);
  const selectAllRef = useRef<HTMLLabelElement>(null);

  // A link may ask for the dialog; it opens once and leaves the address bar.
  const statusKnown = status.data !== undefined || status.isError;
  useEffect(() => {
    if (!openIssue || !statusKnown) return;
    if (canIssue && !keysOff) setIssueOpen(true);
    void navigate({
      search: (previous) => ({
        ...previous,
        view: 'keys' as const,
        dialog: undefined,
      }),
      replace: true,
      resetScroll: false,
    });
  }, [openIssue, statusKnown, canIssue, keysOff, navigate]);

  const all = keys.data?.keys ?? [];
  const active = all.filter((key) => !key.revoked_at_unix_secs);
  const revoked = all.filter((key) => key.revoked_at_unix_secs);
  // Keys revoked elsewhere drop out of the selection.
  const chosen = active.filter((key) => picked.has(key.key_id));
  const showStatus = revoked.length > 0 || (keysOff && active.length > 0);
  const canSelect = canRevoke && active.length > 1;
  const showSelect = selecting && canSelect;
  const columns = 4 + (showSelect ? 1 : 0) + (showStatus ? 1 : 0);

  const togglePicked = (id: string) =>
    setPicked((previous) => {
      const next = new Set(previous);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const stopSelecting = () => {
    setSelecting(false);
    setPicked(new Set());
  };
  // Starting and leaving the selection both remove the button that was pressed.
  const wasSelecting = useRef(false);
  useEffect(() => {
    if (wasSelecting.current === showSelect) return;
    wasSelecting.current = showSelect;
    (showSelect
      ? selectAllRef.current?.querySelector('input')
      : (selectRef.current ?? issueRef.current)
    )?.focus();
  }, [showSelect]);

  const row = (key: ProxyKey) => {
    const gone = Boolean(key.revoked_at_unix_secs);
    return (
      <TableRow
        key={key.key_id}
        interactive={showSelect && !gone}
        onClick={(event) => {
          if (!showSelect || gone) return;
          // The checkbox and its label tick on their own.
          if ((event.target as Element).closest('label')) return;
          togglePicked(key.key_id);
          // Keys work from here on, and Escape leaves the selection.
          event.currentTarget.querySelector('input')?.focus();
        }}
        className={cx(
          '@max-2xl:flex @max-2xl:h-auto @max-2xl:min-h-14 @max-2xl:flex-wrap @max-2xl:items-center @max-2xl:gap-x-3 @max-2xl:gap-y-0.5 @max-2xl:py-2.5',
          gone && 'text-text-faint',
        )}
      >
        {showSelect ? (
          <TableCell className="w-10 @max-2xl:order-1 @max-2xl:w-auto @max-2xl:p-0!">
            {gone ? null : (
              <label className="-m-3 inline-flex cursor-pointer p-3">
                <CheckboxInput
                  aria-label={`Select ${keyName(key)}`}
                  className="size-4 cursor-pointer accent-accent"
                  checked={picked.has(key.key_id)}
                  onChange={() => togglePicked(key.key_id)}
                />
              </label>
            )}
          </TableCell>
        ) : null}
        <TableCell
          className={cx(
            '@max-2xl:order-1 @max-2xl:min-w-0 @max-2xl:flex-1 @max-2xl:p-0!',
            // Leaves room for the menu, never for a fact, on the first line.
            showSelect
              ? '@max-2xl:basis-3/4'
              : '@max-2xl:basis-[calc(100%-6.5rem)]',
          )}
        >
          <div className="flex flex-wrap items-baseline gap-x-2">
            <span className={cx('wrap-anywhere', !gone && 'font-medium')}>
              {key.label || (
                <span className="font-normal text-text-faint">No label</span>
              )}
            </span>
            <span className="font-mono text-data text-text-faint">
              {key.last_4 ? (
                <>
                  <span aria-hidden="true">…</span>
                  <span className="sr-only">ends in </span>
                  {key.last_4}
                </>
              ) : (
                'last 4 unknown'
              )}
            </span>
          </div>
        </TableCell>
        <TableCell
          numeric
          className={cx(
            NARROW_FACT,
            'text-text-muted',
            showSelect && '@max-2xl:ml-7',
          )}
        >
          <span className="@2xl:hidden">Issued </span>
          <RelativeTime ts={key.issued_at_unix_secs * 1000} />
        </TableCell>
        <TableCell numeric className={cx(NARROW_FACT, 'text-text-muted')}>
          {key.last_used_at_unix_secs ? (
            <>
              <span className="@2xl:hidden">Used </span>
              <RelativeTime ts={key.last_used_at_unix_secs * 1000} />
            </>
          ) : (
            'Never used'
          )}
        </TableCell>
        {showStatus ? (
          <TableCell className={NARROW_FACT}>
            {gone ? (
              'Revoked'
            ) : keysOff ? (
              <span className="text-warn-text">Blocked by a setting</span>
            ) : (
              <span className="text-text-muted @max-2xl:sr-only">Active</span>
            )}
          </TableCell>
        ) : null}
        <TableCell className="w-12 py-1 text-right @max-2xl:order-2 @max-2xl:w-auto @max-2xl:p-0!">
          {showSelect ? null : (
            <OverflowMenu
              label={`More actions for ${keyName(key)}`}
              className="bg-transparent! lg:-mr-2"
              items={[
                {
                  id: 'copy',
                  label: 'Copy key ID',
                  icon: <Copy aria-hidden="true" />,
                  description: key.key_id,
                  onSelect: () => void copy(key.key_id, 'Key ID'),
                },
                ...(gone
                  ? []
                  : [
                      {
                        id: 'revoke',
                        label: 'Revoke',
                        icon: <Ban aria-hidden="true" />,
                        tone: 'danger' as const,
                        disabledReason: canRevoke
                          ? undefined
                          : 'Your role cannot revoke keys.',
                        onSelect: () => setRevoking([key]),
                      },
                    ]),
              ]}
            />
          )}
        </TableCell>
      </TableRow>
    );
  };

  return (
    <DetailSection
      title="Proxy keys"
      onKeyDown={(event) => {
        if (
          event.key !== 'Escape' ||
          event.defaultPrevented ||
          !showSelect ||
          // React also bubbles keys from the dialogs below.
          !event.currentTarget.contains(event.target as Node)
        ) {
          return;
        }
        event.preventDefault();
        stopSelecting();
      }}
      description={
        all.length === 0
          ? undefined
          : active.length === 0
            ? 'none active'
            : `${active.length} active`
      }
      action={
        <>
          {showSelect ? (
            <>
              <Button onClick={stopSelecting}>Cancel</Button>
              <Button
                variant="danger"
                disabled={chosen.length === 0}
                onClick={() => {
                  fromSelection.current = true;
                  setRevoking(chosen);
                }}
              >
                {chosen.length === 0
                  ? 'Revoke selected'
                  : `Revoke ${plural(numbers, chosen.length, 'key')}`}
              </Button>
            </>
          ) : canSelect ? (
            <Button
              ref={selectRef}
              variant="ghost"
              onClick={() => setSelecting(true)}
            >
              Select
            </Button>
          ) : null}
          {canIssue && !keysOff && !showSelect ? (
            <Button
              ref={issueRef}
              iconLeft={<KeyRound aria-hidden="true" strokeWidth={1.75} />}
              onClick={() => setIssueOpen(true)}
            >
              Issue key
            </Button>
          ) : null}
        </>
      }
    >
      {keysOff ? (
        <Notice
          tone="warning"
          title="Proxy keys are turned off on this server"
          action={
            <Link
              to="/settings"
              search={{
                category: 'identity',
                field: 'proxy_keys.disabled',
                q: undefined,
              }}
              className={buttonClassName()}
            >
              Open setting
            </Link>
          }
        >
          Existing keys are refused, not revoked, while{' '}
          <code className="font-mono text-data">proxy_keys.disabled</code> is
          on.
        </Notice>
      ) : null}
      {isPermissionDenied(keys.error) ? (
        <PermissionState headingLevel={4} />
      ) : keys.isError && keys.data === undefined ? (
        <LoadFailure
          what="proxy keys"
          error={keys.error}
          onRetry={keys.refetch}
        />
      ) : !keys.isLoading && all.length === 0 ? (
        <p className="border-y border-row py-3.5 text-body text-text-muted">
          No key yet
        </p>
      ) : (
        <Table
          data-testid="api-keys-table"
          aria-label={`Proxy keys of ${principal.name}`}
          className="@max-2xl:block"
        >
          <TableHead
            sticky={false}
            className={cx(!showSelect && NARROW_HIDE, '@max-2xl:block')}
          >
            <tr className="@max-2xl:flex">
              {showSelect ? (
                <TableHeadCell className="w-10 @max-2xl:w-auto">
                  <label
                    ref={selectAllRef}
                    className="-m-3 inline-flex cursor-pointer items-center gap-3 p-3"
                  >
                    <CheckboxInput
                      aria-label="Select all active keys"
                      className="size-4 cursor-pointer accent-accent"
                      checked={chosen.length === active.length}
                      indeterminate={
                        chosen.length > 0 && chosen.length < active.length
                      }
                      onChange={() =>
                        setPicked(
                          chosen.length === active.length
                            ? new Set()
                            : new Set(active.map((key) => key.key_id)),
                        )
                      }
                    />
                    <span aria-hidden="true" className="@2xl:hidden">
                      Select all
                    </span>
                  </label>
                </TableHeadCell>
              ) : null}
              <TableHeadCell className={NARROW_HIDE}>Key</TableHeadCell>
              <TableHeadCell numeric className={NARROW_HIDE}>
                Issued
              </TableHeadCell>
              <TableHeadCell numeric className={NARROW_HIDE}>
                Last used
              </TableHeadCell>
              {showStatus ? (
                <TableHeadCell className={NARROW_HIDE}>Status</TableHeadCell>
              ) : null}
              <TableHeadCell className={NARROW_HIDE}>
                <span className="sr-only">Actions</span>
              </TableHeadCell>
            </tr>
          </TableHead>
          <tbody className="@max-2xl:block">
            {keys.isLoading ? (
              <>
                <SkeletonRow cols={columns} />
                <SkeletonRow cols={columns} />
              </>
            ) : (
              [...active, ...revoked].map(row)
            )}
          </tbody>
        </Table>
      )}
      <Link
        to="/connect"
        search={keysOff ? {} : { auth: 'static' }}
        className={cx(SECTION_LINK_CLASS, 'self-start')}
      >
        Set up a tool in Connect
      </Link>
      <IssueKeyDialog
        open={issueOpen && canIssue}
        principal={principal}
        onClose={() => setIssueOpen(false)}
      />
      <RevokeKeysDialog
        principal={principal}
        targets={revoking}
        lastUsed={(key) =>
          key.last_used_at_unix_secs
            ? `last used ${numbers.ago(
                Date.now() / 1000 - key.last_used_at_unix_secs,
              )}`
            : 'never used'
        }
        onClose={() => setRevoking([])}
        onDone={stopSelecting}
        // Once the selection is done, the button that revoked it is gone.
        finalFocus={() =>
          fromSelection.current && !wasSelecting.current
            ? (issueRef.current ?? selectRef.current)
            : true
        }
      />
    </DetailSection>
  );
}

function RevokeKeysDialog({
  principal,
  targets,
  lastUsed,
  onClose,
  onDone,
  finalFocus,
}: {
  principal: Principal;
  targets: readonly ProxyKey[];
  lastUsed: (key: ProxyKey) => string;
  onClose: () => void;
  onDone: () => void;
  finalFocus: DialogFinalFocusOption;
}) {
  const numbers = useNumbers();
  const client = useQueryClient();
  const revoke = useRevokeKey({ inlineError: true });
  const inFlight = useRef(false);
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState<readonly ProxyKey[]>([]);
  // The copy stays put while the dialog fades out.
  const [shown, setShown] = useState(targets);
  if (targets.length > 0 && targets !== shown) setShown(targets);
  const left = failed.length > 0 ? failed : shown;
  const one = left.length === 1 ? left[0] : undefined;
  const close = () => {
    setFailed([]);
    onClose();
  };

  const submit = async () => {
    if (inFlight.current) return;
    inFlight.current = true;
    setPending(true);
    const results = await Promise.allSettled(
      left.map((key) =>
        revoke.mutateAsync({ id: principal.id, key_id: key.key_id }),
      ),
    );
    const missed = left.filter(
      (_key, index) => results[index]?.status === 'rejected',
    );
    void client.invalidateQueries({ queryKey: qk.principalKeys(principal.id) });
    inFlight.current = false;
    setPending(false);
    const done = left.length - missed.length;
    if (missed.length === 0) {
      toast.success(`${plural(numbers, done, 'key')} revoked`);
      onDone();
      close();
      return;
    }
    // The dialog keeps the keys that are still live, ready for another try.
    setFailed(missed);
    if (done > 0) toast.success(`${plural(numbers, done, 'key')} revoked`);
  };

  return (
    <ImpactDialog
      open={targets.length > 0}
      title={one ? `Revoke ${keyName(one)}?` : `Revoke ${left.length} keys?`}
      description={`Requests from ${principal.name} with ${
        one ? 'this key' : 'these keys'
      } are refused with 401 at once. This cannot be undone.`}
      stops={left.map((key) => `${keyName(key)}, ${lastUsed(key)}`)}
      confirmLabel={one ? 'Revoke key' : `Revoke ${left.length} keys`}
      pending={pending}
      error={
        failed.length > 0
          ? `${
              failed.length === 1 ? 'This key was' : 'These keys were'
            } not revoked and still ${
              failed.length === 1 ? 'works' : 'work'
            }. Try again.`
          : undefined
      }
      finalFocus={finalFocus}
      onCancel={close}
      onConfirm={() => void submit()}
    />
  );
}
