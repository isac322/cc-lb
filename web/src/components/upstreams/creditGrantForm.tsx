// The fields of a credit grant and what counts as a possible one, shared by
// the editor on an upstream and the setup that takes a grant from an agent.

import { Input } from '@ui-sdk/react/input';
import { useState } from 'react';
import { ApiError } from '../../lib/api';
import { HelpIcon } from '../ui/HelpIcon';
import { Button, Field, INPUT_SM_CLASS } from '../ui/primitives';

/** A grant as typed: dollars as text, dates as `YYYY-MM-DD`. */
export interface CreditGrantDraft {
  total: string;
  spent: string;
  start: string;
  expires: string;
  label: string;
}

export type CreditGrantErrors = Partial<Record<keyof CreditGrantDraft, string>>;

export function utcMidnight(date: string): number | null {
  const parsed = Date.parse(`${date}T00:00:00Z`);
  return Number.isFinite(parsed) ? Math.floor(parsed / 1000) : null;
}

/** Micro-dollars of an amount as typed; NaN for anything but a plain decimal. */
export function grantMicros(text: string): number {
  const trimmed = text.trim();
  return /^(\d+\.?\d*|\.\d+)$/.test(trimmed)
    ? Math.round(Number(trimmed) * 1_000_000)
    : Number.NaN;
}

const SPENT_ABOVE_TOTAL = 'Cannot be above the total.';
const EXPIRY_NOT_AFTER_START = 'Must be after the start.';

/** What the server refused, at its field; null for any other failure. */
export function refusedCreditGrant(error: unknown): CreditGrantErrors | null {
  if (!(error instanceof ApiError)) return null;
  switch (error.code) {
    case 'credit_spent_above_total':
      return { spent: SPENT_ABOVE_TOTAL };
    case 'credit_expiry_not_after_start':
      return { expires: EXPIRY_NOT_AFTER_START };
    default:
      return null;
  }
}

export function checkCreditGrant(
  draft: CreditGrantDraft,
  /** The saved start, which the server keeps when none is sent. */
  keptStart?: number,
): CreditGrantErrors {
  const errors: CreditGrantErrors = {};
  const total = grantMicros(draft.total);
  if (!(total > 0)) errors.total = 'Enter an amount above 0.';
  const spent = grantMicros(draft.spent || '0');
  if (Number.isNaN(spent)) errors.spent = 'Enter 0 or more.';
  else if (spent > total) errors.spent = SPENT_ABOVE_TOTAL;
  const start = draft.start ? utcMidnight(draft.start) : null;
  if (draft.start && start === null) errors.start = 'Enter a valid date.';
  if (draft.expires) {
    const expires = utcMidnight(draft.expires);
    // Without a date the server keeps the saved start, or starts now.
    const from = start ?? keptStart ?? Date.now() / 1000;
    if (expires === null) errors.expires = 'Enter a valid date.';
    else if (expires <= from) errors.expires = EXPIRY_NOT_AFTER_START;
  }
  return errors;
}

export function CreditGrantFields({
  id,
  draft,
  errors,
  showErrors,
  busy,
  autoFocus = false,
  onChange,
}: {
  /** Each field's element ID is `<id>-<key>`. */
  id: string;
  draft: CreditGrantDraft;
  errors: CreditGrantErrors;
  /** Saving was tried; until then an error shows once its field was left. */
  showErrors: boolean;
  busy: boolean;
  autoFocus?: boolean;
  onChange: (change: Partial<CreditGrantDraft>) => void;
}) {
  const [touched, setTouched] = useState<ReadonlySet<keyof CreditGrantDraft>>(
    new Set(),
  );
  const field = (key: keyof CreditGrantDraft) => ({
    id: `${id}-${key}`,
    className: INPUT_SM_CLASS,
    value: draft[key],
    // Not disabled while a save runs: focus stays for a correction.
    readOnly: busy,
    onChange: (event: { target: { value: string } }) =>
      onChange({ [key]: event.target.value }),
    onBlur: () => setTouched((previous) => new Set(previous).add(key)),
  });
  const shownError = (key: keyof CreditGrantDraft) =>
    showErrors || touched.has(key) ? errors[key] : undefined;

  return (
    <div className="grid grid-cols-1 gap-x-6 gap-y-4 @lg:grid-cols-2">
      <Field required label="Grant total (USD)" error={shownError('total')}>
        <Input
          {...field('total')}
          autoFocus={autoFocus}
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
          <Input {...field('expires')} aria-label="Expires (UTC)" type="date" />
          {draft.expires ? (
            <Button
              variant="ghost"
              disabled={busy}
              onClick={() => onChange({ expires: '' })}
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
  );
}
