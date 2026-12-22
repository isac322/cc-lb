import {
  Dialog,
  DialogBackdrop,
  DialogContent,
  DialogTitle,
  DialogViewport,
} from '@ui-sdk/react/dialog';
import { type ReactNode, type RefObject, useId, useRef, useState } from 'react';
import { CheckboxInput } from '../ui/NativeControls';
import { Button, cx, Notice } from '../ui/primitives';

export interface ImpactDialogProps {
  open: boolean;
  /** Names the object: "Turn off claude-max-platform?" */
  title: ReactNode;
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
  children?: ReactNode;
}

function ImpactList({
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
          // biome-ignore lint/suspicious/noArrayIndexKey: static sentences without identity.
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

function ImpactDialogBody({
  title,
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
  children,
  cancelRef,
}: Omit<ImpactDialogProps, 'open'> & {
  cancelRef: RefObject<HTMLButtonElement | null>;
}) {
  const [checked, setChecked] = useState(false);
  const checkId = useId();
  const reasonId = useId();
  const blocked = requireCheck != null && !checked;
  return (
    <>
      <div className="min-h-0 overflow-y-auto px-5 pt-5 pb-5">
        <DialogTitle className="text-title-section text-text [overflow-wrap:anywhere]">
          {title}
        </DialogTitle>
        <div className="mt-4 flex flex-col gap-5">
          {alternative ? (
            <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-3 surface-raise rounded-md px-4 py-3">
              <p className="min-w-0 flex-1 basis-56 text-body text-text">
                {alternative.description ?? 'You can undo this instead.'}
              </p>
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
        </div>
      </div>
      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-subtle px-5 py-3 max-sm:flex-col-reverse max-sm:items-stretch">
        {blocked ? (
          <p
            id={reasonId}
            className="mr-auto text-caption text-text-faint max-sm:order-1"
          >
            Tick the box to continue
          </p>
        ) : null}
        <Button ref={cancelRef} disabled={pending} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant={tone === 'danger' ? 'danger-solid' : 'primary'}
          disabled={blocked}
          aria-describedby={blocked ? reasonId : undefined}
          loading={pending}
          onClick={onConfirm}
          className="h-auto min-h-8 whitespace-normal py-1.5 text-center [overflow-wrap:anywhere]"
        >
          {confirmLabel}
        </Button>
      </div>
    </>
  );
}

/**
 * The one dialog for risky actions: what stops, the reversible alternative,
 * and what cannot be restored. Focus starts on Cancel. It stays open while
 * `pending` and shows `error` in place; the caller closes it on success.
 */
export function ImpactDialog({ open, ...body }: ImpactDialogProps) {
  const cancelRef = useRef<HTMLButtonElement>(null);
  return (
    <Dialog
      open={open}
      closeOnOutsidePress={false}
      dismissible={!body.pending}
      container={typeof document === 'undefined' ? undefined : document.body}
      onOpenChange={(next, details) => {
        if (next) return;
        if (body.pending) details.cancel();
        else body.onCancel();
      }}
    >
      <DialogBackdrop className="fixed inset-0 z-50 bg-modal-backdrop transition-opacity duration-150 ease-out motion-reduce:transition-none data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <DialogViewport className="fixed inset-0 z-50 flex items-center justify-center p-4 md:p-6">
        <DialogContent
          render={<div role="alertdialog" />}
          initialFocus={() => cancelRef.current}
          className={cx(
            'relative grid w-full max-w-[32rem] grid-rows-[minmax(0,1fr)_auto] overflow-hidden surface-overlay rounded-lg border border-subtle outline-none',
            'max-h-[calc(100dvh-2rem)] transition-opacity duration-150 ease-out motion-reduce:transition-none data-[ending-style]:opacity-0 data-[starting-style]:opacity-0',
          )}
        >
          <ImpactDialogBody {...body} cancelRef={cancelRef} />
        </DialogContent>
      </DialogViewport>
    </Dialog>
  );
}
