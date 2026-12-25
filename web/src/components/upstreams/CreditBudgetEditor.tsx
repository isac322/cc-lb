import { useId, useState } from 'react';
import type { CreditGrantUsage } from '../../lib/api';
import { failureText, reportFailure } from '../../lib/errors';
import {
  useDeleteUpstreamCreditGrant,
  useUpsertUpstreamCreditGrant,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { Button, Notice } from '../ui/primitives';
import { useSingleFlight } from './connect/saving';
import {
  type CreditGrantDraft,
  type CreditGrantErrors,
  CreditGrantFields,
  checkCreditGrant,
  grantMicros,
  refusedCreditGrant,
  utcMidnight,
} from './creditGrantForm';

function dateInput(unixSecs: number | null | undefined): string {
  return unixSecs && Number.isFinite(unixSecs)
    ? new Date(unixSecs * 1000).toISOString().slice(0, 10)
    : '';
}

function draftOf(grant: CreditGrantUsage | null): CreditGrantDraft {
  return {
    total: grant ? String(grant.total_amount_usd_micros / 1_000_000) : '',
    spent:
      grant && grant.baseline_spent_usd_micros > 0
        ? String(grant.baseline_spent_usd_micros / 1_000_000)
        : '',
    start: dateInput(grant?.tracking_start_unix_secs),
    expires: dateInput(grant?.expires_at_unix_secs),
    label: grant?.label ?? '',
  };
}

/** Credit an operator tracks by hand: how much there is and since when. */
export function CreditBudgetEditor({
  upstreamId,
  upstreamName,
  creditGrant,
  onClose,
}: {
  upstreamId: string;
  upstreamName: string;
  creditGrant: CreditGrantUsage | null;
  onClose: () => void;
}) {
  const save = useUpsertUpstreamCreditGrant();
  const remove = useDeleteUpstreamCreditGrant();
  // The grant as it was when editing began: a poll must not turn an
  // untouched date into a change.
  const [opened] = useState(creditGrant);
  const [initial] = useState(() => draftOf(creditGrant));
  const [draft, setDraft] = useState(initial);
  const [tried, setTried] = useState(false);
  const once = useSingleFlight();
  const [failure, setFailure] = useState<string | null>(null);
  // What the server refused, until the draft changes.
  const [refused, setRefused] = useState<CreditGrantErrors | null>(null);
  const formId = useId();
  const dirty = (Object.keys(initial) as (keyof CreditGrantDraft)[]).some(
    (key) => draft[key] !== initial[key],
  );
  const guard = useDirtyGuard({
    dirty,
    onDiscard: onClose,
    searchKeys: ['selectedId', 'view'],
  });
  const errors = checkCreditGrant(draft, opened?.tracking_start_unix_secs);
  const busy = save.isPending || remove.isPending;

  /** Puts the grant back as it was when editing began. */
  const offerUndo = (message: string) =>
    undoToast({
      key: `upstream:${upstreamId}:credit-grant`,
      message,
      onUndo: () => {
        (opened
          ? save.mutateAsync({
              id: upstreamId,
              body: {
                total_amount_usd_micros: opened.total_amount_usd_micros,
                baseline_spent_usd_micros: opened.baseline_spent_usd_micros,
                tracking_start_unix_secs: opened.tracking_start_unix_secs,
                expires_at_unix_secs: opened.expires_at_unix_secs ?? null,
                label: opened.label ?? null,
              },
            })
          : remove.mutateAsync(upstreamId)
        ).catch((error: unknown) =>
          reportFailure(
            `Credit grant for ${upstreamName} was not put back`,
            error,
          ),
        );
      },
    });

  const showInvalid = (invalid: CreditGrantErrors) => {
    const [first] = Object.keys(invalid);
    if (!first) return false;
    setTried(true);
    document.getElementById(`${formId}-${first}`)?.focus();
    return true;
  };

  const submit = async () => {
    if (busy || showInvalid(errors)) return;
    setFailure(null);
    setRefused(null);
    const start =
      opened && draft.start === initial.start
        ? opened.tracking_start_unix_secs
        : draft.start
          ? utcMidnight(draft.start)
          : null;
    const expires =
      opened && draft.expires === initial.expires
        ? (opened.expires_at_unix_secs ?? null)
        : draft.expires
          ? utcMidnight(draft.expires)
          : null;
    try {
      await save.mutateAsync({
        id: upstreamId,
        body: {
          total_amount_usd_micros: grantMicros(draft.total),
          baseline_spent_usd_micros: grantMicros(draft.spent || '0'),
          label: draft.label.trim() || null,
          ...(start !== null ? { tracking_start_unix_secs: start } : {}),
          expires_at_unix_secs: expires,
        },
      });
      offerUndo(`Credit grant for ${upstreamName} saved`);
      onClose();
    } catch (error) {
      const invalid = refusedCreditGrant(error);
      if (invalid) {
        setRefused(invalid);
        showInvalid(invalid);
      } else {
        setFailure(failureText('The grant was not saved', error));
      }
    }
  };
  const clear = async () => {
    setFailure(null);
    try {
      await remove.mutateAsync(upstreamId);
      offerUndo(`Credit grant for ${upstreamName} removed`);
      onClose();
    } catch (error) {
      setFailure(failureText('The grant was not removed', error));
    }
  };

  return (
    <form
      noValidate
      className="flex max-w-form flex-col gap-4"
      data-testid="credit-budget-editor"
      onSubmit={(event) => {
        event.preventDefault();
        void once(submit);
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.stopPropagation();
        if (!busy) guard.guardClose(onClose);
      }}
    >
      <CreditGrantFields
        id={formId}
        draft={draft}
        errors={{ ...errors, ...refused }}
        showErrors={tried}
        busy={busy}
        autoFocus
        onChange={(change) => {
          setRefused(null);
          setDraft((previous) => ({ ...previous, ...change }));
        }}
      />
      {failure ? (
        <Notice tone="danger" role="alert">
          {failure}
        </Notice>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="submit"
          variant="primary"
          loading={save.isPending}
          disabled={remove.isPending || (!dirty && !save.isPending)}
          data-testid="save-credit-budget-btn"
        >
          Save grant
        </Button>
        <Button disabled={busy} onClick={onClose}>
          Cancel
        </Button>
        {opened ? (
          <Button
            variant="danger"
            className="@lg:ml-auto"
            loading={remove.isPending}
            disabled={save.isPending}
            onClick={() => void once(clear)}
          >
            Remove grant
          </Button>
        ) : null}
      </div>
      <DirtyGuardDialog guard={guard} subject="the credit grant" />
    </form>
  );
}
