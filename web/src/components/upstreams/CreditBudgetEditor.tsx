import { Input } from '@ui-sdk/react/input';
import { useId, useState } from 'react';
import type { CreditGrantUsage } from '../../lib/api';
import { failureText, reportFailure } from '../../lib/errors';
import {
  useDeleteUpstreamCreditGrant,
  useUpsertUpstreamCreditGrant,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { HelpIcon } from '../ui/HelpIcon';
import { Button, Field, INPUT_SM_CLASS, Notice } from '../ui/primitives';

function dateInput(unixSecs: number | null | undefined): string {
  return unixSecs && Number.isFinite(unixSecs)
    ? new Date(unixSecs * 1000).toISOString().slice(0, 10)
    : '';
}

function utcMidnight(date: string): number | null {
  const parsed = Date.parse(`${date}T00:00:00Z`);
  return Number.isFinite(parsed) ? Math.floor(parsed / 1000) : null;
}

/** Dollars as typed; NaN for anything but a plain decimal. */
function amountOf(text: string): number {
  const trimmed = text.trim();
  return /^(\d+\.?\d*|\.\d+)$/.test(trimmed) ? Number(trimmed) : Number.NaN;
}

interface Draft {
  total: string;
  spent: string;
  start: string;
  expires: string;
  label: string;
}

function draftOf(grant: CreditGrantUsage | null): Draft {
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

type DraftErrors = Partial<Record<keyof Draft, string>>;

function check(draft: Draft, keptStart: number | undefined): DraftErrors {
  const errors: DraftErrors = {};
  const total = amountOf(draft.total);
  if (!(total > 0)) errors.total = 'Enter an amount above 0.';
  const spent = amountOf(draft.spent || '0');
  if (Number.isNaN(spent)) errors.spent = 'Enter 0 or more.';
  else if (spent > total) errors.spent = 'Cannot be above the total.';
  const start = draft.start ? utcMidnight(draft.start) : null;
  if (draft.start && start === null) errors.start = 'Enter a valid date.';
  if (draft.expires) {
    const expires = utcMidnight(draft.expires);
    // Without a date the server keeps the saved start, or starts now.
    const from = start ?? keptStart ?? Date.now() / 1000;
    if (expires === null) errors.expires = 'Enter a valid date.';
    else if (expires <= from) errors.expires = 'Must be after the start.';
  }
  return errors;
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
  const [touched, setTouched] = useState<ReadonlySet<keyof Draft>>(new Set());
  const [failure, setFailure] = useState<string | null>(null);
  const formId = useId();
  const dirty = (Object.keys(initial) as (keyof Draft)[]).some(
    (key) => draft[key] !== initial[key],
  );
  const guard = useDirtyGuard({
    dirty,
    onDiscard: onClose,
    searchKeys: ['selectedId', 'view'],
  });
  const errors = check(draft, opened?.tracking_start_unix_secs);
  const busy = save.isPending || remove.isPending;

  const field = (key: keyof Draft) => ({
    id: `${formId}-${key}`,
    className: INPUT_SM_CLASS,
    value: draft[key],
    // Not disabled while a save runs: focus stays for a correction.
    readOnly: busy,
    onChange: (event: { target: { value: string } }) => {
      const { value } = event.target;
      setDraft((previous) => ({ ...previous, [key]: value }));
    },
    onBlur: () => setTouched((previous) => new Set(previous).add(key)),
  });
  const shownError = (key: keyof Draft) =>
    touched.has(key) ? errors[key] : undefined;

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
          reportFailure('The credit grant was not put back', error),
        );
      },
    });

  const submit = async () => {
    if (busy) return;
    const [invalid] = Object.keys(errors);
    if (invalid) {
      setTouched(new Set(Object.keys(draft) as (keyof Draft)[]));
      document.getElementById(`${formId}-${invalid}`)?.focus();
      return;
    }
    setFailure(null);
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
          total_amount_usd_micros: Math.round(
            amountOf(draft.total) * 1_000_000,
          ),
          baseline_spent_usd_micros: Math.round(
            amountOf(draft.spent || '0') * 1_000_000,
          ),
          label: draft.label.trim() || null,
          ...(start !== null ? { tracking_start_unix_secs: start } : {}),
          expires_at_unix_secs: expires,
        },
      });
      offerUndo(`Credit grant of ${upstreamName} saved`);
      onClose();
    } catch (error) {
      setFailure(failureText('The grant was not saved', error));
    }
  };
  const clear = async () => {
    setFailure(null);
    try {
      await remove.mutateAsync(upstreamId);
      offerUndo(`Credit grant of ${upstreamName} removed`);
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
        void submit();
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.stopPropagation();
        if (!busy) guard.guardClose(onClose);
      }}
    >
      <div className="grid grid-cols-1 gap-x-6 gap-y-4 @lg:grid-cols-2">
        <Field required label="Grant total (USD)" error={shownError('total')}>
          <Input
            {...field('total')}
            autoFocus
            aria-label="Grant total (USD)"
            inputMode="decimal"
            autoComplete="off"
          />
        </Field>
        <Field
          label="Already spent (USD)"
          labelHelp={
            <HelpIcon
              label="Already spent"
              text="Spent before tracking starts. Empty for a new grant."
            />
          }
          error={shownError('spent')}
        >
          <Input
            {...field('spent')}
            aria-label="Already spent (USD)"
            inputMode="decimal"
            autoComplete="off"
            placeholder="0"
          />
        </Field>
        <Field label="Tracking start (UTC)" error={shownError('start')}>
          <Input
            {...field('start')}
            aria-label="Tracking start (UTC)"
            type="date"
          />
        </Field>
        <Field label="Expires (UTC, optional)" error={shownError('expires')}>
          <div className="flex items-center gap-2">
            <Input
              {...field('expires')}
              aria-label="Expires (UTC)"
              type="date"
            />
            {draft.expires ? (
              <Button
                variant="ghost"
                disabled={busy}
                onClick={() =>
                  setDraft((previous) => ({ ...previous, expires: '' }))
                }
              >
                Clear date
              </Button>
            ) : null}
          </div>
        </Field>
        <Field label="Label (optional)">
          <Input
            {...field('label')}
            aria-label="Credit grant label"
            placeholder="Monthly credit"
          />
        </Field>
      </div>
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
            onClick={() => void clear()}
          >
            Remove grant
          </Button>
        ) : null}
      </div>
      <DirtyGuardDialog guard={guard} subject="the credit grant" />
    </form>
  );
}
