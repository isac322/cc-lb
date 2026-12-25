import { ChevronDown } from 'lucide-react';
import { type ReactNode, useEffect, useId, useRef, useState } from 'react';
import { Button, cx } from '../ui/primitives';

const FIRST_FIELD =
  'input:not([type=hidden]):not(:disabled), textarea:not(:disabled), select:not(:disabled), [role=combobox]:not([aria-disabled=true]), [role=radio][tabindex="0"], [role=switch], button:not(:disabled)';

/**
 * One setting: its name, its current value and Edit. While `editor` is
 * given it replaces the value in place and takes focus; when it goes away
 * focus returns to Edit. `help` and `details` belong to the opened row; a
 * row that cannot be edited opens them with "Details".
 */
export function ValueRow({
  label,
  value,
  note,
  help,
  editor,
  onEdit,
  editLabel,
  action = 'Edit',
  disabledReason,
  details,
  id,
  'data-testid': testId,
}: {
  label: ReactNode;
  value: ReactNode;
  /** Quiet qualifier beside the value: "default", "was 30 seconds". */
  note?: ReactNode;
  help?: ReactNode;
  editor?: ReactNode;
  onEdit?: () => void;
  /** Accessible name of Edit, naming its object. Needed with `onEdit`. */
  editLabel?: string;
  /** What the button says: "Open" when it leads to a drawer. */
  action?: string;
  disabledReason?: ReactNode;
  details?: ReactNode;
  id?: string;
  'data-testid'?: string;
}) {
  const editing = editor != null && editor !== false;
  const editorRef = useRef<HTMLDivElement>(null);
  const editRef = useRef<HTMLButtonElement>(null);
  const openedHere = useRef(false);
  const [showDetails, setShowDetails] = useState(false);
  const labelId = useId();
  const reasonId = useId();
  const detailsId = useId();
  const hasMore = help != null || details != null;
  const readOnly = onEdit == null || disabledReason != null;

  useEffect(() => {
    if (!openedHere.current) return;
    if (editing) {
      const editor = editorRef.current;
      // An editor may have put focus on a field of its own choice.
      if (editor && !editor.contains(document.activeElement)) {
        editor
          .querySelector<HTMLElement>(FIRST_FIELD)
          ?.focus({ preventScroll: false });
      }
    } else {
      openedHere.current = false;
      const active = document.activeElement;
      if (active === null || active === document.body) {
        editRef.current?.focus({ preventScroll: true });
      }
    }
  }, [editing]);

  return (
    <div
      id={id}
      data-testid={testId}
      data-editing={editing || undefined}
      className="@container border-b border-subtle"
    >
      <div
        className={cx(
          'grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 py-2.5',
          '@xl:min-h-12 @xl:grid-cols-[minmax(0,15rem)_minmax(0,1fr)_auto] @xl:py-1.5',
        )}
      >
        <div
          id={labelId}
          className={cx(
            'text-body text-text-muted @xl:text-text',
            editing && 'col-span-2 @xl:col-span-1 @xl:self-start @xl:pt-1.5',
          )}
        >
          {label}
        </div>
        {editing ? (
          <div
            ref={editorRef}
            role="group"
            aria-labelledby={labelId}
            className="col-span-2 flex min-w-0 flex-col gap-2 @xl:py-0.5"
          >
            <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
              <div className="min-w-0 flex-1 basis-64">{editor}</div>
              {note != null ? (
                <div className="text-caption text-text-faint [overflow-wrap:anywhere]">
                  {note}
                </div>
              ) : null}
            </div>
            {help != null ? (
              <div className="max-w-[65ch] text-body-sm text-text-muted">
                {help}
              </div>
            ) : null}
            {details}
          </div>
        ) : (
          <>
            <div className="col-start-1 min-w-0 @xl:col-start-auto">
              <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                <div className="min-w-0 text-body font-medium text-text [overflow-wrap:anywhere]">
                  {value}
                </div>
                {note != null ? (
                  <div className="text-body-sm text-text-faint">{note}</div>
                ) : null}
              </div>
              {disabledReason != null ? (
                <div
                  id={reasonId}
                  className="mt-0.5 text-caption text-text-faint"
                >
                  {disabledReason}
                </div>
              ) : null}
            </div>
            <div className="col-start-2 row-span-2 row-start-1 flex items-center gap-1 @xl:col-start-auto @xl:row-span-1 @xl:row-start-auto">
              {readOnly && hasMore ? (
                <Button
                  variant="ghost"
                  aria-expanded={showDetails}
                  aria-controls={showDetails ? detailsId : undefined}
                  aria-describedby={labelId}
                  onClick={() => setShowDetails((shown) => !shown)}
                  iconRight={
                    <ChevronDown
                      aria-hidden="true"
                      strokeWidth={1.75}
                      className={cx(
                        'transition-transform motion-reduce:transition-none',
                        showDetails && 'rotate-180',
                      )}
                    />
                  }
                >
                  Details
                </Button>
              ) : null}
              {onEdit ? (
                <Button
                  ref={editRef}
                  variant="ghost"
                  aria-label={editLabel}
                  aria-disabled={disabledReason != null || undefined}
                  aria-describedby={
                    disabledReason != null ? reasonId : undefined
                  }
                  className={cx(
                    // The button's own `max-w-full` would eat half of the margin.
                    disabledReason != null
                      ? 'control-disabled'
                      : '-mr-3 max-w-none!',
                  )}
                  onClick={() => {
                    if (disabledReason != null) return;
                    openedHere.current = true;
                    onEdit();
                  }}
                >
                  {action}
                </Button>
              ) : null}
            </div>
          </>
        )}
      </div>
      {!editing && readOnly && hasMore && showDetails ? (
        <div
          id={detailsId}
          className="flex max-w-[65ch] flex-col gap-2 pb-4 text-body-sm text-text-muted @xl:ml-64"
        >
          {help}
          {details}
        </div>
      ) : null}
    </div>
  );
}
