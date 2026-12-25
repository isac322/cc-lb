import { type ReactNode, useEffect, useId, useState } from 'react';
import { Button, cx, Notice } from '../../ui/primitives';
import { ConflictNotice } from '../draft';

/**
 * A draft of one access setting. The record keeps updating underneath: when
 * this very setting changes elsewhere, `conflict` asks before saving over it.
 */
export function useAccessDraft<T>({
  current,
  initial = current,
  same,
  onDirty,
}: {
  current: T;
  /** What the form opens with, when that is not the saved value itself. */
  initial?: T;
  same: (a: T, b: T) => boolean;
  onDirty: (dirty: boolean) => void;
}) {
  const [base, setBase] = useState(current);
  const [draft, setDraft] = useState(initial);
  const dirty = !same(draft, base);
  useEffect(() => {
    onDirty(dirty);
    return () => onDirty(false);
  }, [dirty, onDirty]);
  return {
    draft,
    setDraft,
    dirty,
    conflict: !same(base, current) && !same(draft, current),
    keepMine: () => setBase(current),
  };
}

/** Save and Cancel, the failure and the edit conflict of one inline editor. */
export function AccessForm({
  subject,
  latest,
  conflict,
  error,
  saving,
  locked,
  unchanged,
  onKeepMine,
  onCancel,
  onSubmit,
  children,
}: {
  /** What is being edited, for the conflict notice: "The model list". */
  subject: string;
  /** The value saved elsewhere, in words. */
  latest: string;
  conflict: boolean;
  error: string | undefined;
  saving: boolean;
  /** Another write to this principal is in flight. */
  locked: boolean;
  /** There is nothing to save yet. */
  unchanged: boolean;
  onKeepMine: () => void;
  onCancel: () => void;
  onSubmit: () => void;
  children: ReactNode;
}) {
  return (
    <form
      noValidate
      className="flex min-w-0 flex-col gap-4 pb-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (!saving && !locked && !conflict && !unchanged) onSubmit();
      }}
    >
      {children}
      {conflict ? (
        <div className="flex flex-col gap-2">
          <ConflictNotice
            subject={subject}
            ready
            onKeep={onKeepMine}
            onDiscard={onCancel}
          />
          <p className="text-body-sm text-text-muted wrap-anywhere">
            It is now: {latest}. If you keep your changes, saving replaces it.
          </p>
        </div>
      ) : null}
      {error && !conflict ? (
        <Notice tone="danger" title="Not saved">
          {error}
        </Notice>
      ) : null}
      <div className="flex gap-2">
        <Button
          type="submit"
          variant="primary"
          data-save=""
          loading={saving}
          disabled={locked || conflict || unchanged}
        >
          {saving ? 'Saving...' : 'Save'}
        </Button>
        <Button disabled={saving} onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

export type AccessMode = 'any' | 'selected';

/** "Any" or "Only selected". The choice itself decides, never an empty list. */
export function AccessModeChoice({
  legend,
  mode,
  onChange,
  options,
  disabled,
}: {
  legend: string;
  mode: AccessMode;
  onChange: (mode: AccessMode) => void;
  options: readonly { mode: AccessMode; label: string; hint?: string }[];
  disabled: boolean;
}) {
  const name = useId();
  return (
    <fieldset disabled={disabled} className="flex min-w-0 flex-col gap-1">
      <legend className="sr-only">{legend}</legend>
      {options.map((option) => (
        <label
          key={option.mode}
          className="flex min-h-11 cursor-pointer items-start gap-2.5 py-1.5 lg:min-h-8"
        >
          <input
            type="radio"
            name={name}
            className="mt-0.5 size-4 shrink-0 cursor-pointer accent-accent"
            checked={mode === option.mode}
            onChange={() => onChange(option.mode)}
          />
          <span
            className={cx(
              'flex min-w-0 flex-wrap gap-x-2 text-body',
              mode === option.mode ? 'text-text' : 'text-text-muted',
            )}
          >
            <span className="font-medium">{option.label}</span>
            {option.hint ? (
              <span className="text-text-faint">{option.hint}</span>
            ) : null}
          </span>
        </label>
      ))}
    </fieldset>
  );
}

export function FieldProblem({
  id,
  children,
}: {
  id: string;
  children: ReactNode;
}) {
  return (
    <p id={id} role="alert" className="text-body-sm text-danger-text">
      {children}
    </p>
  );
}
