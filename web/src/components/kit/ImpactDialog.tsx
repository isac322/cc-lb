import { type ReactNode, useId, useState } from 'react';
import { CheckboxInput } from '../ui/NativeControls';
import {
  Button,
  ConfirmDialog,
  cx,
  type DialogFinalFocusOption,
  Notice,
} from '../ui/primitives';
import { useOverlayHistory } from './useOverlayHistory';

export interface ImpactDialogProps {
  open: boolean;
  /** Names the object: "Turn off claude-max-platform?" */
  title: ReactNode;
  /** One line under the title. */
  description?: ReactNode;
  /** What stops or changes, how many are affected, when it was last used. */
  stops: readonly ReactNode[];
  /** What will not come back. */
  lost?: readonly ReactNode[];
  /** The reversible way out, offered first. */
  alternative?: {
    label: string;
    onSelect: () => void;
    description?: ReactNode;
  };
  /** Names the action and the object: "Delete claude-max-platform". */
  confirmLabel: string;
  tone?: 'danger' | 'neutral';
  onConfirm: () => void;
  onCancel: () => void;
  pending?: boolean;
  error?: ReactNode;
  /** A sentence the user must tick before the action is available. */
  requireCheck?: ReactNode;
  /** Disables the action and says why beside it. */
  confirmDisabledReason?: ReactNode;
  /** Quiet secondary buttons at the footer's left. */
  footerStart?: ReactNode;
  /** Focus owner on close, for flows that swap one dialog for another. */
  finalFocus?: DialogFinalFocusOption;
  children?: ReactNode;
}

/** What an action stops or loses, for a review outside the dialog too. */
export function ImpactList({
  heading,
  items,
}: {
  heading: string;
  items: readonly ReactNode[];
}) {
  const id = useId();
  return (
    <section aria-labelledby={id}>
      <h3 id={id} className="text-label text-text-muted">
        {heading}
      </h3>
      <ul className="mt-1.5 flex flex-col gap-1.5 text-body text-text">
        {items.map((item, index) => (
          <li key={index} className="relative pl-4">
            <span
              aria-hidden="true"
              className="absolute left-0.5 top-[0.55em] size-1 rounded-full bg-text-faint"
            />
            {item}
          </li>
        ))}
      </ul>
    </section>
  );
}

/**
 * The one dialog for risky actions: what stops, the reversible alternative,
 * and what cannot be restored. Focus starts on Cancel. It stays open while
 * `pending` and shows `error` in place; the caller closes it on success. Back
 * cancels it, like Escape.
 */
export function ImpactDialog({
  open,
  title,
  description,
  stops,
  lost = [],
  alternative,
  confirmLabel,
  tone = 'danger',
  onConfirm,
  onCancel,
  pending = false,
  error,
  requireCheck,
  confirmDisabledReason,
  footerStart,
  finalFocus,
  children,
}: ImpactDialogProps) {
  const [checked, setChecked] = useState(false);
  const checkId = useId();
  useOverlayHistory(open, () => {
    if (!pending) onCancel();
  });
  const reasonId = useId();
  // Every opening asks again.
  if (!open && checked) setChecked(false);
  const blockedReason =
    confirmDisabledReason ??
    (requireCheck != null && !checked ? 'Tick the box to continue' : null);
  const blocked = blockedReason != null;
  const reason = blocked ? (
    <span id={reasonId} className="text-caption text-text-faint">
      {blockedReason}
    </span>
  ) : undefined;
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onCancel();
      }}
      size="md"
      title={title}
      description={description}
      confirmLabel={confirmLabel}
      destructive={tone === 'danger'}
      initialFocus="cancel"
      pending={pending}
      confirmDisabled={blocked}
      confirmDescribedBy={blocked ? reasonId : undefined}
      closeOnConfirm={false}
      finalFocus={finalFocus}
      onConfirm={onConfirm}
      footerStart={footerStart ?? reason}
    >
      <div className="flex flex-col gap-5">
        {alternative ? (
          <div
            className={cx(
              'flex flex-wrap items-center justify-between gap-x-4 gap-y-3',
              alternative.description
                ? 'surface-raise rounded-md px-4 py-3'
                : undefined,
            )}
          >
            {alternative.description ? (
              <p className="min-w-0 flex-1 basis-56 text-body text-text">
                {alternative.description}
              </p>
            ) : null}
            <Button disabled={pending} onClick={alternative.onSelect}>
              {alternative.label}
            </Button>
          </div>
        ) : null}
        {stops.length > 0 ? (
          <ImpactList heading="What happens" items={stops} />
        ) : null}
        {lost.length > 0 ? (
          <ImpactList heading="What will not come back" items={lost} />
        ) : null}
        {children}
        {requireCheck != null ? (
          <label
            htmlFor={checkId}
            className="flex min-h-11 cursor-pointer items-start gap-2.5 py-2.5 text-body text-text lg:min-h-0 lg:py-0"
          >
            <CheckboxInput
              id={checkId}
              className="mt-0.5 size-4 shrink-0 accent-accent"
              checked={checked}
              disabled={pending}
              onChange={(event) => setChecked(event.currentTarget.checked)}
            />
            <span>{requireCheck}</span>
          </label>
        ) : null}
        {error ? <Notice tone="danger">{error}</Notice> : null}
        {/* Beside other footer buttons the reason would be squeezed. */}
        {footerStart != null ? reason : null}
      </div>
    </ConfirmDialog>
  );
}
