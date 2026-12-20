import { switchPrimitive } from '@ui-sdk/core/switch';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  Dialog,
  DialogBackdrop,
  DialogClose,
  DialogContent,
  DialogDescription,
  type DialogFinalFocus,
  type DialogOpenChangeDetails,
  DialogTitle,
  DialogViewport,
} from '@ui-sdk/react/dialog';
import { usePart, usePrimitive } from '@ui-sdk/react/primitive';
import {
  createRadioGroupController,
  Radio,
  RadioGroup,
} from '@ui-sdk/react/radio';
import { Tooltip, TooltipContent, TooltipTrigger } from '@ui-sdk/react/tooltip';
import {
  CircleAlert,
  CircleCheck,
  HelpCircle,
  Info,
  TriangleAlert,
  X,
} from 'lucide-react';
import {
  type ButtonHTMLAttributes,
  cloneElement,
  createContext,
  Fragment,
  type HTMLAttributes,
  type InputHTMLAttributes,
  isValidElement,
  type ReactNode,
  type Ref,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

// ─── classnames helper ───────────────────────────────────────────────────────
export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

// ─── Card ────────────────────────────────────────────────────────────────────
/** Self-contained object: flat panel on the ground, 1px line, 6px radius. */
export function Card({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('glass rounded-md', className)} {...rest} />;
}
export function CardBody({
  className,
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('p-4', className)} {...rest} />;
}

// ─── Button ──────────────────────────────────────────────────────────────────
/**
 * - `primary`: one per view, the commit action (Save, Create, Continue):
 *   solid accent with accent-ink text.
 * - `secondary`: the default; 1px outline on transparent. Toolbars, pairs.
 * - `ghost`: tertiary, in-row links, icon-adjacent actions.
 * - `danger`: outline; page-level Delete / Revoke.
 * - `danger-solid`: only the confirm button of a destructive `ConfirmDialog`.
 */
type ButtonVariant =
  'primary' | 'secondary' | 'ghost' | 'danger' | 'danger-solid';
type ButtonSize = 'sm' | 'md' | 'lg';
interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  ref?: Ref<HTMLButtonElement>;
  variant?: ButtonVariant;
  size?: ButtonSize;
  fullWidth?: boolean;
  iconLeft?: ReactNode;
  iconRight?: ReactNode;
  loading?: boolean;
}
const BTN_VARIANTS: Record<ButtonVariant, string> = {
  primary:
    'bg-accent border border-accent text-accent-ink hover:bg-accent-hover hover:border-accent-hover disabled:hover:bg-accent disabled:hover:border-accent',
  secondary:
    'border border-subtle-strong text-text hover:bg-panel-strong disabled:hover:bg-transparent',
  ghost: 'text-text-muted hover:bg-overlay-5 hover:text-text',
  danger:
    'border border-danger text-danger-text hover:bg-danger/10 disabled:hover:bg-transparent',
  'danger-solid':
    'bg-danger-solid border border-danger-solid text-white hover:bg-danger-solid-hover',
};
const BTN_SIZES: Record<ButtonSize, string> = {
  sm: 'h-7 px-2.5 text-xs gap-1.5 [&_svg]:size-3.5',
  md: 'h-8 px-3 text-[0.8125rem] gap-1.5 [&_svg]:size-3.5',
  lg: 'h-9 px-3.5 text-sm gap-2 [&_svg]:size-4',
};
/**
 * The Button chrome as a class string, for elements that must stay a real
 * anchor (never popup-blocked, keeps link semantics) yet look like a Button.
 */
export function buttonClassName(
  variant: ButtonVariant = 'secondary',
  size: ButtonSize = 'md',
): string {
  return cx(
    'inline-flex items-center justify-center rounded-sm font-medium whitespace-nowrap transition-colors select-none [&_svg]:shrink-0',
    // Phones: every button is at least a 40px touch target.
    'max-md:min-h-10',
    // A loading button keeps its look (spinner, busy cursor); only a
    // button that is unavailable takes the shared disabled look.
    'disabled:not-aria-busy:control-disabled aria-busy:cursor-progress',
    'focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
    BTN_VARIANTS[variant],
    BTN_SIZES[size],
  );
}
export function Button({
  variant = 'secondary',
  size = 'md',
  fullWidth,
  iconLeft,
  iconRight,
  loading = false,
  className,
  children,
  type,
  disabled,
  'aria-busy': ariaBusy,
  onClick,
  ...rest
}: ButtonProps) {
  // A disabled primary is not the commit action yet: it renders as a
  // disabled secondary so a grey slab never reads as the primary.
  const look =
    variant === 'primary' && disabled && !loading ? 'secondary' : variant;
  // `disabled` and `aria-busy` are applied after the prop spread so a loading
  // Button can never be re-enabled or stripped of its busy state by callers.
  return (
    <SdkButton
      type={type ?? 'button'}
      className={cx(
        buttonClassName(look, size),
        fullWidth ? 'w-full' : '',
        className,
      )}
      {...rest}
      disabled={loading || disabled}
      render={
        <button onClick={onClick} aria-busy={loading ? true : ariaBusy} />
      }
    >
      {loading ? <Spinner className="w-3 h-3" /> : iconLeft}
      {children}
      {iconRight}
    </SdkButton>
  );
}

/**
 * Icon-only button. `label` is required and becomes the accessible name.
 * Below `md` the hit area is 44×44 for touch; from `md` up it is 32×32. The
 * glyph is 16px regardless of the icon's own size classes.
 */
export function IconButton({
  className,
  children,
  label,
  type,
  onClick,
  ...rest
}: Omit<ButtonProps, 'loading'> & { label: string }) {
  return (
    <SdkButton
      type={type ?? 'button'}
      aria-label={label}
      className={cx(
        'inline-flex shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors [&_svg]:size-4 [&_svg]:shrink-0',
        'h-11 w-11 md:h-8 md:w-8 hover:bg-overlay-5 hover:text-text',
        'disabled:control-disabled',
        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
        className,
      )}
      {...rest}
      render={<button onClick={onClick} />}
    >
      {children}
    </SdkButton>
  );
}

// ─── Badge ───────────────────────────────────────────────────────────────────
/**
 * 20px sentence-case tag. `accent` is an outlined chip (the mockup's
 * "binds pool"); tones are tone/12 fills. `mono` is for machine strings
 * (model IDs, key IDs) only. At most one status badge per object header;
 * healthy states are shown by omission.
 */
type BadgeTone = 'neutral' | 'accent' | 'ok' | 'warn' | 'danger' | 'mono';
const BADGE_TONES: Record<BadgeTone, string> = {
  neutral: 'bg-overlay-5 text-text-muted text-caption font-medium',
  accent: 'border border-accent text-accent-text text-caption font-medium',
  ok: 'bg-overlay-5 text-traffic-success-text text-caption font-medium',
  warn: 'bg-warn/12 text-warn-text text-caption font-medium',
  danger: 'bg-danger/12 text-danger-text text-caption font-medium',
  mono: 'bg-overlay-4 text-text font-mono text-data',
};
export function Badge({
  tone = 'neutral',
  children,
  className,
}: {
  tone?: BadgeTone;
  children: ReactNode;
  className?: string;
}) {
  return (
    <span
      className={cx(
        'inline-flex min-h-5 items-center gap-1 rounded-sm px-1.5 tabular-nums',
        BADGE_TONES[tone],
        className,
      )}
    >
      {children}
    </span>
  );
}

// ─── StatusBadge (dot + label) ───────────────────────────────────────────────
const STATUS_TEXT: Record<
  'ok' | 'warn' | 'danger' | 'neutral' | 'live',
  string
> = {
  ok: 'text-traffic-success-text',
  neutral: 'text-text-muted',
  live: 'text-text-muted',
  warn: 'text-warn-text',
  danger: 'text-danger-text',
};
/** Dot + phrase. Success renders green, warn amber, danger red. */
export function StatusBadge({
  tone,
  label,
}: {
  tone: 'ok' | 'warn' | 'danger' | 'neutral' | 'live';
  label: ReactNode;
}) {
  return (
    <span
      className={cx(
        'inline-flex h-5 shrink-0 items-center gap-1.5 whitespace-nowrap text-label',
        STATUS_TEXT[tone],
      )}
    >
      <span aria-hidden="true" className={cx('status-dot', tone)} />
      <span>{label}</span>
    </span>
  );
}

// ─── Skeleton ────────────────────────────────────────────────────────────────
export function Skeleton({
  as: Component = 'div',
  className,
  style,
}: {
  as?: 'div' | 'span';
  className?: string;
  style?: React.CSSProperties;
}) {
  const classNames = className?.split(/\s+/) ?? [];
  const hasHeight = classNames.some(
    (name) => name.startsWith('h-') || name.startsWith('size-'),
  );
  const hasWidth = classNames.some(
    (name) => name.startsWith('w-') || name.startsWith('size-'),
  );

  return (
    <Component
      aria-hidden="true"
      className={cx(
        'skeleton',
        !hasHeight && 'h-4',
        !hasWidth && 'w-full',
        className,
      )}
      style={style}
    />
  );
}
export function SkeletonRow({
  cols = 5,
  className,
  style,
  cellClassNames,
  skeletonClassNames,
}: {
  cols?: number;
  className?: string;
  style?: React.CSSProperties;
  cellClassNames?: readonly (string | undefined)[];
  skeletonClassNames?: readonly (string | undefined)[];
}) {
  return (
    <tr
      className={cx('border-b border-row', className)}
      style={style}
      aria-hidden="true"
    >
      {Array.from({ length: cols }).map((_, i) => (
        <td key={i} className={cx('px-3 py-2', cellClassNames?.[i])}>
          <Skeleton className={skeletonClassNames?.[i]} />
        </td>
      ))}
    </tr>
  );
}

// ─── EmptyState ──────────────────────────────────────────────────────────────
/**
 * Quiet, centred empty state with no frame of its own: it sits inside the
 * card or section that owns the data, and that container shrinks to it.
 * In-card empties usually need only `title`.
 */
export function EmptyState({
  icon,
  title,
  description,
  action,
  headingLevel = 3,
}: {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  /**
   * Outline level of the title. Default 3 suits a state inside a titled
   * section or card; use 2 directly under a page's h1.
   */
  headingLevel?: 2 | 3 | 4;
}) {
  const Heading = `h${headingLevel}` as const;
  return (
    <div className="flex flex-col items-center justify-center text-center py-8 px-4">
      {icon ? (
        <div className="mb-2 text-text-faint [&_svg]:size-5">{icon}</div>
      ) : null}
      <Heading
        className={cx(
          description || action
            ? 'text-title-card text-text'
            : 'text-body-sm text-text-muted',
        )}
      >
        {title}
      </Heading>
      {description ? (
        <p className="mt-1 text-body-sm text-text-muted max-w-md">
          {description}
        </p>
      ) : null}
      {action ? <div className="mt-4">{action}</div> : null}
    </div>
  );
}

// ─── Modal ────────────────────────────────────────────────────────────────────
type DialogInteraction = 'mouse' | 'touch' | 'pen' | 'keyboard' | '';
type DialogFinalFocusOption =
  | boolean
  | RefObject<HTMLElement | null>
  | ((
      interaction: DialogInteraction,
    ) => boolean | HTMLElement | null | undefined)
  | ((interaction: DialogInteraction) => void);

function useDialogFinalFocus(target: DialogFinalFocusOption | undefined) {
  const latestTarget = useRef(target);
  const interaction = useRef<DialogInteraction>('');
  useLayoutEffect(() => {
    latestTarget.current = target;
  }, [target]);

  const captureInteraction = (details: DialogOpenChangeDetails) => {
    const { source } = details;
    interaction.current =
      source === 'mouse' ||
      source === 'touch' ||
      source === 'pen' ||
      source === 'keyboard'
        ? source
        : '';
  };

  // An SDK focus function can pick an element but cannot dynamically opt out
  // of restoration. Window swaps use that opt-out so the next dialog can take
  // focus without sending it through the underlying trigger.
  const ref = useCallback((content: HTMLDivElement | null) => {
    if (!content) return;
    const doc = content.ownerDocument;
    const opener = doc.activeElement;
    interaction.current = '';
    return () => {
      const active = doc.activeElement;
      if (active && active !== doc.body && !content.contains(active)) return;
      const callback = latestTarget.current;
      if (typeof callback !== 'function') return;
      const result = callback(interaction.current);
      if (result === false || result === undefined) return;
      const next = result === true || result === null ? opener : result;
      queueMicrotask(() => {
        if (
          !content.isConnected &&
          doc.activeElement === doc.body &&
          next instanceof HTMLElement &&
          next.isConnected
        ) {
          next.focus({ preventScroll: true });
        }
      });
    };
  }, []);

  const finalFocus: DialogFinalFocus | undefined =
    typeof target === 'function' || target === false
      ? 'none'
      : target && target !== true
        ? () => target.current
        : undefined;
  return {
    finalFocus,
    ref: typeof target === 'function' ? ref : undefined,
    captureInteraction,
  };
}
const MODAL_AUTO_SIZE_CLASS = {
  sm: 'max-w-[25rem]',
  md: 'max-w-[32rem]',
  lg: 'max-w-[44rem]',
} as const;

const MODAL_WIZARD_SIZE_CLASS = {
  sm: 'md:max-w-[25rem]',
  md: 'md:max-w-[32rem]',
  lg: 'md:max-w-[44rem]',
} as const;

const CONFIRM_SIZE_CLASS = {
  sm: 'max-w-[25rem]',
  md: 'max-w-[32rem]',
} as const;

export function Modal({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  size = 'md',
  layout = 'auto',
  scrollResetKey,
  preventDismiss = false,
  finalFocus,
}: {
  open: boolean;
  onOpenChange: (open: boolean, eventDetails: DialogOpenChangeDetails) => void;
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  size?: 'sm' | 'md' | 'lg';
  layout?: 'auto' | 'wizard';
  scrollResetKey?: string | number;
  preventDismiss?: boolean;
  /** Optional focus owner for workflows opened without a Dialog.Trigger. */
  finalFocus?: DialogFinalFocusOption;
}) {
  const bodyRef = useRef<HTMLDivElement>(null);
  const focus = useDialogFinalFocus(finalFocus);
  useEffect(() => {
    if (!open || scrollResetKey === undefined) return;
    if (bodyRef.current) bodyRef.current.scrollTop = 0;
  }, [open, scrollResetKey]);

  const positionClass =
    layout === 'wizard'
      ? cx(
          'h-dvh w-full max-w-none rounded-none border-0',
          'md:h-[min(38rem,calc(100dvh-3rem))] md:w-full md:rounded-md md:border',
          MODAL_WIZARD_SIZE_CLASS[size],
        )
      : cx(
          'w-full max-h-[calc(100dvh-2rem)] rounded-md border md:max-h-[min(82dvh,44rem)]',
          MODAL_AUTO_SIZE_CLASS[size],
        );

  return (
    <Dialog
      open={open}
      container={typeof document === 'undefined' ? undefined : document.body}
      dismissible={!preventDismiss}
      onOpenChange={(nextOpen, details) => {
        if (!nextOpen && preventDismiss) {
          details.cancel();
          return;
        }
        focus.captureInteraction(details);
        onOpenChange(nextOpen, details);
      }}
    >
      <DialogBackdrop className="fixed inset-0 z-50 bg-modal-backdrop transition-opacity duration-150 ease-out motion-reduce:transition-none data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <DialogViewport
        data-slot="dialog-viewport"
        className={cx(
          'fixed inset-0 z-50 flex items-center justify-center',
          layout === 'wizard' ? 'p-0 md:p-6' : 'p-4 md:p-6',
        )}
      >
        <DialogContent
          ref={focus.ref}
          finalFocus={focus.finalFocus}
          data-dialog-layout={layout}
          data-dialog-size={size}
          className={cx(
            'relative outline-none bg-bg-sub border-subtle-strong shadow-overlay',
            'grid grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden',
            'transition-[opacity,transform] duration-150 ease-out motion-reduce:transition-none',
            'data-[ending-style]:opacity-0 data-[starting-style]:opacity-0',
            'motion-safe:data-[ending-style]:scale-95 motion-safe:data-[starting-style]:scale-95',
            positionClass,
          )}
        >
          <div
            data-slot="dialog-header"
            className="flex items-start justify-between gap-3 px-4 py-3 border-b border-subtle"
          >
            <div className="min-w-0">
              <DialogTitle className="text-title-section text-text">
                {title}
              </DialogTitle>
              {description ? (
                <DialogDescription className="mt-0.5 text-body-sm text-text-muted">
                  {description}
                </DialogDescription>
              ) : null}
            </div>
            <DialogClose
              aria-label="Close dialog"
              disabled={preventDismiss}
              aria-disabled={preventDismiss || undefined}
              className={cx(
                'inline-flex shrink-0 items-center justify-center text-text-muted hover:text-text rounded-sm',
                'h-11 w-11 -mr-2 md:mr-0 md:h-8 md:w-8 hover:bg-overlay-5',
                'focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
                'disabled:control-disabled',
              )}
            >
              <X className="w-4 h-4" />
            </DialogClose>
          </div>
          <div
            ref={bodyRef}
            data-slot="dialog-body"
            className={
              layout === 'wizard'
                ? 'min-h-0 flex flex-col md:flex-row overflow-hidden'
                : 'min-h-0 overflow-y-auto p-4'
            }
          >
            {children}
          </div>
          {footer ? (
            <div
              data-slot="dialog-footer"
              className="px-4 py-3 border-t border-subtle flex flex-wrap md:flex-nowrap items-center justify-end gap-2 min-h-[3.5rem]"
            >
              {footer}
            </div>
          ) : null}
        </DialogContent>
      </DialogViewport>
    </Dialog>
  );
}

export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel = 'Confirm',
  cancelLabel = 'Cancel',
  size = 'sm',
  destructive = false,
  onConfirm,
  confirmDisabled = false,
  pending = false,
  closeOnConfirm = true,
  finalFocus,
  children,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description?: ReactNode;
  /** Block content (form controls) below the description paragraph. */
  children?: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  size?: 'sm' | 'md';
  destructive?: boolean;
  onConfirm: () => void;
  confirmDisabled?: boolean;
  pending?: boolean;
  closeOnConfirm?: boolean;
  finalFocus?: DialogFinalFocusOption;
}) {
  const actionFocusRef = useRef<HTMLButtonElement>(null);
  const focus = useDialogFinalFocus(finalFocus);
  // The SDK only provides a viewport for Dialog, so use its modal behavior
  // with the alertdialog role and no outside dismissal.
  return (
    <Dialog
      open={open}
      container={typeof document === 'undefined' ? undefined : document.body}
      closeOnOutsidePress={false}
      dismissible={!pending}
      onOpenChange={(nextOpen, details) => {
        if (!nextOpen && pending) {
          details.cancel();
          return;
        }
        focus.captureInteraction(details);
        onOpenChange(nextOpen);
      }}
    >
      <DialogBackdrop className="fixed inset-0 z-50 bg-modal-backdrop transition-opacity duration-150 ease-out motion-reduce:transition-none data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <DialogViewport
        data-slot="dialog-viewport"
        className="fixed inset-0 z-50 flex items-center justify-center p-4 md:p-6"
      >
        <DialogContent
          render={<div role="alertdialog" />}
          initialFocus={() => actionFocusRef.current}
          ref={focus.ref}
          finalFocus={focus.finalFocus}
          data-dialog-size={size}
          className={cx(
            'relative w-full max-h-[calc(100dvh-2rem)] md:max-h-[min(76dvh,38rem)] outline-none',
            'bg-bg-sub border border-subtle-strong rounded-md shadow-overlay grid grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden',
            'transition-[opacity,transform] duration-150 ease-out motion-reduce:transition-none',
            'data-[ending-style]:opacity-0 data-[starting-style]:opacity-0',
            'motion-safe:data-[ending-style]:scale-95 motion-safe:data-[starting-style]:scale-95',
            CONFIRM_SIZE_CLASS[size],
          )}
        >
          <div data-slot="dialog-header" className="px-4 pt-4">
            <DialogTitle className="text-title-card text-text">
              {title}
            </DialogTitle>
          </div>
          <div
            data-slot="dialog-body"
            className="min-h-0 px-4 pt-2 pb-4 overflow-y-auto"
          >
            {description ? (
              <DialogDescription className="text-body text-text-muted">
                {description}
              </DialogDescription>
            ) : null}
            {children ? <div className="mt-3">{children}</div> : null}
          </div>
          <div
            data-slot="dialog-footer"
            className="px-4 py-3 border-t border-subtle flex flex-wrap md:flex-nowrap items-center justify-end gap-2 min-h-[3.5rem]"
          >
            {/* A destructive confirm must not be one stray Enter away: focus
              lands on Cancel, and on the confirm button otherwise. */}
            <DialogClose
              className={buttonClassName()}
              disabled={pending}
              render={<button ref={destructive ? actionFocusRef : undefined} />}
            >
              {cancelLabel}
            </DialogClose>
            <Button
              ref={!destructive ? actionFocusRef : undefined}
              disabled={confirmDisabled}
              loading={pending}
              onClick={() => {
                onConfirm();
                if (closeOnConfirm) onOpenChange(false);
              }}
              variant={destructive ? 'danger-solid' : 'primary'}
            >
              {confirmLabel}
            </Button>
          </div>
        </DialogContent>
      </DialogViewport>
    </Dialog>
  );
}

export function Hint({
  label,
  children,
  side = 'top',
  stopClickPropagation = true,
  openOnFocus = true,
  openOnActivate = false,
}: {
  label: ReactNode;
  children: ReactNode;
  side?: 'top' | 'right' | 'bottom' | 'left';
  stopClickPropagation?: boolean;
  /** When false, keyboard focus does not open the hint; click/Enter/Space does. */
  openOnFocus?: boolean;
  /**
   * Open on click/Enter/Space even when focus also opens it. For triggers
   * whose only job is the hint: a touch tap need not focus a button, so focus
   * alone cannot be the tap path. Action buttons leave this off.
   */
  openOnActivate?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | undefined>(
    undefined,
  );
  const mouseOnlyHover = useRef(false);
  const touchPointer = useRef(false);
  const enabled = Boolean(label);
  const hoverDelay = 200;

  const cancelPendingHover = useCallback(() => {
    clearTimeout(hoverTimer.current);
    hoverTimer.current = undefined;
  }, []);

  useLayoutEffect(() => {
    if (enabled) return cancelPendingHover;
    cancelPendingHover();
  }, [enabled, cancelPendingHover]);

  function scheduleHover(mouseOnly: boolean) {
    if (!enabled || open || hoverTimer.current !== undefined) return;
    mouseOnlyHover.current = mouseOnly;
    hoverTimer.current = setTimeout(() => {
      hoverTimer.current = undefined;
      setOpen(true);
    }, hoverDelay);
  }

  const trigger =
    isValidElement<Pick<HTMLAttributes<HTMLElement>, 'aria-describedby'>>(
      children,
    ) && children.type !== Fragment ? (
      children
    ) : (
      <span>{children}</span>
    );

  // Keep the same trigger mounted when focus opens its hint mid-press.
  return (
    <Tooltip
      open={enabled && open}
      container={typeof document === 'undefined' ? undefined : document.body}
      disabled={!enabled}
      delay={hoverDelay}
      closeOnPress={false}
      type="description"
      onOpenChange={(next, details) => {
        // The SDK skips its delay for a warm group. Hint always waits.
        if (
          next &&
          (details.reason === 'trigger-hover' ||
            (details.reason === 'trigger-focus' && !openOnFocus))
        ) {
          details.cancel();
          return;
        }
        cancelPendingHover();
        mouseOnlyHover.current = false;
        setOpen(next);
      }}
    >
      <TooltipTrigger
        render={trigger}
        onPointerEnter={(event) => {
          touchPointer.current = event.pointerType === 'touch';
          if (!touchPointer.current) scheduleHover(false);
        }}
        onPointerLeave={cancelPendingHover}
        onMouseEnter={() => {
          if (!touchPointer.current) scheduleHover(true);
        }}
        onMouseLeave={() => {
          if (!mouseOnlyHover.current) return;
          cancelPendingHover();
          mouseOnlyHover.current = false;
          setOpen(false);
        }}
        onBlur={cancelPendingHover}
        onFocus={
          enabled && openOnFocus
            ? () => {
                cancelPendingHover();
                mouseOnlyHover.current = false;
                setOpen(true);
              }
            : undefined
        }
        onClick={
          enabled
            ? (event) => {
                if (stopClickPropagation) event.stopPropagation();
                if (!openOnFocus || openOnActivate) {
                  cancelPendingHover();
                  mouseOnlyHover.current = false;
                  setOpen((current) => openOnFocus || !current);
                }
              }
            : undefined
        }
      />
      {enabled ? (
        <TooltipContent
          side={side}
          sideOffset={4}
          collisionPadding={5}
          className="z-50 max-h-[var(--available-height)] max-w-xs overflow-y-auto px-2 py-1 text-caption rounded-sm bg-bg-sub border border-subtle-strong text-text shadow-overlay"
        >
          {open ? label : null}
        </TooltipContent>
      ) : null}
    </Tooltip>
  );
}

// ─── PageHeader (the page's single h1) ───────────────────────────────────────
/**
 * The shell's top bar shows the current page's name. `AppShell` publishes
 * it here so a `PageHeader` whose string title matches keeps its h1 for
 * assistive tech but does not print the same words twice.
 */
const ShellPageTitleContext = createContext<string | null>(null);
export const ShellPageTitleProvider = ShellPageTitleContext.Provider;

/**
 * `text-title-page` h1 with an optional one-line description and actions.
 * When the title equals the top bar's page name the h1 is visually hidden
 * and only the description and actions show.
 */
export function PageHeader({
  title,
  description,
  actions,
}: {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
}) {
  const shellTitle = useContext(ShellPageTitleContext);
  const titleInShell = typeof title === 'string' && title === shellTitle;
  if (titleInShell && !description && !actions) {
    return (
      <header className="sr-only">
        <h1>{title}</h1>
      </header>
    );
  }
  return (
    <header className="mb-8 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
      <div className="min-w-0">
        <h1 className={titleInShell ? 'sr-only' : 'text-title-page text-text'}>
          {title}
        </h1>
        {description ? (
          <div
            className={cx(
              'max-w-[70ch] text-body text-text-muted',
              titleInShell ? undefined : 'mt-1',
            )}
          >
            {description}
          </div>
        ) : null}
      </div>
      {actions ? (
        <div className="flex flex-wrap items-center gap-2">{actions}</div>
      ) : null}
    </header>
  );
}

// ─── Section (used in pages) ─────────────────────────────────────────────────
export const SECTION_LINK_CLASS =
  'inline-flex items-center gap-1 rounded-sm text-body-sm font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-md:min-h-11';

/**
 * A flat, titled page region: sentence-case `text-title-section` h2 on the
 * ground, 16px to its content, no box. Sections are separated by space,
 * not rules. The page title comes from `PageHeader`.
 */
export function Section({
  title,
  titleAddon,
  subtitle,
  action,
  children,
  className,
}: {
  title?: ReactNode;
  titleAddon?: ReactNode;
  subtitle?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={cx('flex flex-col gap-4', className)}>
      {title || titleAddon || action ? (
        <header
          className={cx(
            'flex flex-wrap justify-between gap-x-4 gap-y-2',
            subtitle ? 'items-start' : 'items-center',
          )}
        >
          {/* Phones: content-sized basis, so a long action wraps under the
              title instead of squeezing it. */}
          <div className="min-w-0 flex-1 max-md:basis-auto">
            {title || titleAddon ? (
              <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                {title ? (
                  <h2 className="text-title-section text-text">{title}</h2>
                ) : null}
                {titleAddon}
              </div>
            ) : null}
            {subtitle ? (
              <div
                className="mt-0.5 min-h-4 text-body-sm text-text-muted"
                data-slot="section-subtitle"
              >
                {subtitle}
              </div>
            ) : null}
          </div>
          {action ? <div className="flex-shrink-0">{action}</div> : null}
        </header>
      ) : null}
      {children}
    </section>
  );
}

// ─── Spinner ─────────────────────────────────────────────────────────────────
export function Spinner({ className }: { className?: string }) {
  return (
    <svg
      className={cx('animate-spin', className ?? 'w-4 h-4 text-text-muted')}
      viewBox="0 0 24 24"
      fill="none"
    >
      <circle
        cx="12"
        cy="12"
        r="10"
        stroke="currentColor"
        strokeOpacity="0.2"
        strokeWidth="2"
      />
      <path
        d="M4 12a8 8 0 018-8"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
    </svg>
  );
}

// ─── Field (label + control container) ───────────────────────────────────────
const NATIVE_FORM_CONTROLS: Record<string, true> = {
  input: true,
  select: true,
  textarea: true,
};
type NativeControlProps = {
  required?: boolean;
  'aria-required'?: boolean;
  'aria-invalid'?: boolean;
  'aria-describedby'?: string;
};

/**
 * Label + control. When the only child is a native `input`/`select`/`textarea`
 * it receives `required`/`aria-required`, `aria-invalid`, and
 * `aria-describedby` pointing at the hint or error, which render outside the
 * `<label>` so they describe the control instead of joining its name. Custom
 * controls wire `errorId`/`hintId` themselves.
 */
function FieldLabelHelp({
  label,
  text,
}: {
  readonly label: string;
  readonly text: ReactNode;
}) {
  return (
    <Hint
      label={
        <span className="block max-w-72 whitespace-normal leading-5">
          {text}
        </span>
      }
      side="top"
      openOnActivate
    >
      <button
        type="button"
        aria-label={label}
        data-slot="help-hint"
        className="relative inline-flex h-4 w-4 max-md:h-6 max-md:w-7 max-md:-my-1 shrink-0 cursor-help items-center justify-center rounded-sm text-text-faint transition-colors after:absolute after:-inset-1.5 after:content-[''] hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
      >
        <HelpCircle aria-hidden="true" className="h-3.5 w-3.5" />
      </button>
    </Hint>
  );
}

const FieldLabelContext = createContext<string | undefined>(undefined);

export function useFieldLabelId(): string | undefined {
  return useContext(FieldLabelContext);
}

export function Field({
  label,
  hint,
  labelHelp,
  error,
  errorId,
  hintId,
  children,
  required,
}: {
  label: string;
  hint?: string;
  labelHelp?: ReactNode;
  error?: string;
  errorId?: string;
  hintId?: string;
  children: ReactNode;
  required?: boolean;
}) {
  const generatedId = useId();
  const labelId = `${generatedId}-label`;
  const resolvedErrorId = errorId ?? `${generatedId}-error`;
  const resolvedHintId = hintId ?? `${generatedId}-hint`;
  const resolvedControlId = `${generatedId}-control`;
  const describedBy = error ? resolvedErrorId : hint ? resolvedHintId : null;

  let control = children;
  let hasNativeControl = false;
  let controlId = resolvedControlId;
  if (
    isValidElement<NativeControlProps & { id?: string }>(children) &&
    typeof children.type === 'string' &&
    NATIVE_FORM_CONTROLS[children.type]
  ) {
    hasNativeControl = true;
    const only = children;
    controlId = only.props.id ?? resolvedControlId;
    const own = only.props['aria-describedby'];
    const merged = [own, describedBy].filter(Boolean).join(' ');
    control = cloneElement(only, {
      ...(labelHelp && !only.props.id ? { id: controlId } : {}),
      ...(required ? { required: true, 'aria-required': true } : {}),
      ...(error ? { 'aria-invalid': true } : {}),
      ...(merged ? { 'aria-describedby': merged } : {}),
    });
  }

  const labeledControl = (
    <FieldLabelContext.Provider value={labelId}>
      {control}
    </FieldLabelContext.Provider>
  );

  const labelContent = (
    <>
      {label}
      {required ? (
        <span aria-hidden="true" className="text-danger-text ml-1">
          *
        </span>
      ) : null}
    </>
  );

  return (
    <div className="flex flex-col gap-1">
      {labelHelp ? (
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-1.5">
            {hasNativeControl ? (
              <label htmlFor={controlId} className="text-label text-text-muted">
                {labelContent}
              </label>
            ) : (
              <span id={labelId} className="text-label text-text-muted">
                {labelContent}
              </span>
            )}
            <FieldLabelHelp label={`${label} info`} text={labelHelp} />
          </div>
          {labeledControl}
        </div>
      ) : (
        <label className="flex flex-col gap-1.5">
          <span id={labelId} className="text-label text-text-muted">
            {labelContent}
          </span>
          {labeledControl}
        </label>
      )}
      {hint && !error ? (
        <span id={resolvedHintId} className="text-caption text-text-faint">
          {hint}
        </span>
      ) : null}
      {error ? (
        <span id={resolvedErrorId} className="text-caption text-danger-text">
          {error}
        </span>
      ) : null}
    </div>
  );
}

// ─── ToggleSwitch ────────────────────────────────────────────────────────────
type ToggleSwitchName =
  | { label: ReactNode; 'aria-label'?: string }
  | { label?: undefined; 'aria-label': string };

/**
 * 36×20 accent switch over a native checkbox. Needs an accessible name: a
 * visible `label`, or `aria-label` when the surrounding row already shows one.
 */
export function ToggleSwitch({
  label,
  description,
  labelHelp,
  className,
  variant = 'card',
  size = 'md',
  id,
  checked,
  defaultChecked,
  onChange,
  ...rest
}: Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'aria-label' | 'size'> &
  ToggleSwitchName & {
    description?: ReactNode;
    /** Optional interactive help icon rendered outside the toggle `<label>`. */
    labelHelp?: ReactNode;
    /**
     * 'card' renders the toggle as an in-card well (fill, no border) for
     * standalone settings rows. 'compact' drops the well so the switch can
     * sit inline inside a denser header row.
     */
    variant?: 'card' | 'compact';
    /**
     * 'md' matches standard settings/header rows. 'sm' scales down the track
     * and label for secondary options tucked inside a prompt or helper card.
     */
    size?: 'md' | 'sm';
  }) {
  const inputRef = useRef<HTMLInputElement>(null);
  const autoId = useId();
  const inputId = id ?? autoId;
  const controlId = labelHelp ? inputId : id;
  const compact = variant === 'compact';
  const small = size === 'sm';
  const hasText = label != null || description != null;
  const control = usePrimitive(switchPrimitive, {
    checked,
    defaultChecked,
    disabled: rest.disabled,
    onCheckedChange: (next, details) => {
      if (details.reason !== 'imperative') return;
      const input = inputRef.current;
      if (!input || input.matches(':disabled')) {
        details.cancel();
      } else if (input.checked !== next) {
        input.click();
      }
    },
  });
  const reset = control.api.internal.reset;
  const resetChecked = checked ?? defaultChecked ?? false;

  // Let the browser reset the actual checkbox, then mirror an uncontrolled
  // reset to the SDK without dispatching input or change events.
  useLayoutEffect(() => {
    const input = inputRef.current;
    if (input && input.defaultChecked !== resetChecked) {
      input.defaultChecked = resetChecked;
    }
  });
  useLayoutEffect(() => {
    if (checked !== undefined) return;
    const document = inputRef.current?.ownerDocument;
    if (!document) return;
    const onReset = (event: Event) => {
      const input = inputRef.current;
      if (!input || event.target !== input.form) return;
      queueMicrotask(() => {
        if (!event.defaultPrevented && inputRef.current === input) reset();
      });
    };
    document.addEventListener('reset', onReset, true);
    return () => document.removeEventListener('reset', onReset, true);
  }, [checked, reset]);

  // Bind the SDK root to the native checkbox without the button behavior
  // or the separate form input that the SDK's React Switch supplies.
  const checkbox = usePart(
    control,
    'root',
    {},
    {
      id: controlId,
      ref: inputRef,
      render: ({ ref }, state) => (
        <input
          {...rest}
          id={controlId}
          ref={ref}
          data-slot="switch"
          type="checkbox"
          className="peer sr-only"
          checked={state.checked}
          onChange={(event) => {
            control.api.setChecked(event.currentTarget.checked, {
              reason: 'press',
              event: event.nativeEvent,
            });
            onChange?.(event);
          }}
        />
      ),
    },
    'input',
  );
  const thumb = usePart(
    control,
    'thumb',
    {},
    {
      className: cx(
        'pointer-events-none absolute left-0.5 top-0.5 rounded-full bg-text-muted transition-transform motion-reduce:transition-none peer-checked:bg-accent-ink peer-disabled:bg-text-disabled peer-checked:peer-disabled:bg-text-disabled',
        small
          ? 'h-3 w-3 peer-checked:translate-x-3'
          : 'h-4 w-4 peer-checked:translate-x-4',
      ),
    },
    'span',
  );
  const rowClassName = cx(
    compact
      ? cx(
          'flex min-h-[44px] min-w-0 cursor-pointer items-center gap-2',
          small ? 'md:min-h-6' : 'md:min-h-7',
        )
      : cx(
          'well flex min-w-0 cursor-pointer justify-between gap-4 px-3 py-2.5',
          description ? 'items-start' : 'items-center',
        ),
    rest.disabled ? 'cursor-not-allowed' : undefined,
    className,
  );
  const track = (
    <span
      className={cx(
        'relative inline-flex shrink-0',
        small ? 'h-4 w-7' : 'h-5 w-9',
        compact || !description ? undefined : 'mt-0.5',
      )}
    >
      {checkbox}
      <span className="absolute inset-0 rounded-full border border-subtle-strong bg-progress-track transition-colors peer-checked:border-accent peer-checked:bg-accent peer-disabled:border-dashed peer-disabled:border-border-disabled peer-disabled:bg-transparent peer-checked:peer-disabled:border-border-disabled peer-checked:peer-disabled:bg-progress-track peer-focus-visible:outline-2 peer-focus-visible:outline-accent peer-focus-visible:outline-offset-2" />
      {thumb}
    </span>
  );
  if (labelHelp) {
    return (
      <div className={rowClassName}>
        {hasText ? (
          <div className="min-w-0">
            {label != null ? (
              <div
                className={cx(
                  'flex items-center gap-1.5',
                  small ? 'text-caption' : 'text-body-sm',
                  rest.disabled
                    ? 'text-text-disabled'
                    : small
                      ? 'text-text-muted'
                      : 'text-text',
                )}
              >
                <label
                  htmlFor={inputId}
                  className={cx(
                    'min-w-0 cursor-pointer',
                    rest.disabled ? 'cursor-not-allowed' : undefined,
                  )}
                >
                  {label}
                </label>
                {labelHelp}
              </div>
            ) : null}
            {description ? (
              <span className="mt-0.5 block text-caption text-text-faint">
                {description}
              </span>
            ) : null}
          </div>
        ) : null}
        <label
          htmlFor={inputId}
          className={cx(
            'shrink-0 cursor-pointer',
            rest.disabled ? 'cursor-not-allowed' : undefined,
          )}
        >
          {track}
        </label>
      </div>
    );
  }
  return (
    <label className={rowClassName}>
      {hasText ? (
        <span className="min-w-0">
          {label != null ? (
            <span
              className={cx(
                'block',
                small ? 'text-caption' : 'text-body-sm',
                rest.disabled
                  ? 'text-text-disabled'
                  : small
                    ? 'text-text-muted'
                    : 'text-text',
              )}
            >
              {label}
            </span>
          ) : null}
          {description ? (
            <span className="mt-0.5 block text-caption text-text-faint">
              {description}
            </span>
          ) : null}
        </span>
      ) : null}
      {track}
    </label>
  );
}

// ─── SegmentedControl ────────────────────────────────────────────────────────
export interface SegmentedOption<T extends string | number> {
  value: T;
  label: ReactNode;
}

/** Desktop outer height 32 (md) / 28 (sm); 40px segments below `md` for touch. */
const SEGMENT_SIZES = {
  sm: 'h-10 max-md:min-w-10 md:h-[1.375rem] px-2 text-xs',
  md: 'h-10 max-md:min-w-10 md:h-[1.625rem] px-2.5 text-[0.8125rem]',
} as const;

/**
 * Single-choice segmented control (ARIA radiogroup). Arrow keys move and
 * select, Home/End jump to the ends; only the selected segment is tabbable.
 */
export function SegmentedControl<T extends string | number>({
  value,
  onChange,
  options,
  ariaLabel,
  size = 'md',
  className,
}: {
  value: T;
  onChange: (value: T) => void;
  options: readonly SegmentedOption<T>[];
  ariaLabel: string;
  size?: 'sm' | 'md';
  className?: string;
}) {
  const [controller] = useState(createRadioGroupController);
  return (
    <RadioGroup
      value={
        options.some((option) => option.value === value) ? String(value) : null
      }
      controller={controller}
      onValueChange={(next) => {
        if (next === null) return;
        const option = options.find((option) => String(option.value) === next);
        if (option && option.value !== value) onChange(option.value);
      }}
      onKeyDown={(event) => {
        // The SDK owns arrow navigation. Home and End also select an endpoint
        // in this control rather than scrolling the surrounding page.
        if (event.key !== 'Home' && event.key !== 'End') return;
        event.preventDefault();
        const end = event.key === 'Home' ? 0 : -1;
        const option = options.at(end);
        if (!option) return;
        const radios =
          event.currentTarget.querySelectorAll<HTMLElement>('[role="radio"]');
        radios[end === 0 ? 0 : radios.length - 1]?.focus();
        controller.setValue(String(option.value), {
          reason: 'list-navigation',
          event: event.nativeEvent,
        });
      }}
      loop
      aria-label={ariaLabel}
      className={cx(
        'inline-flex items-center gap-0.5 rounded-sm border border-subtle-strong p-0.5',
        className,
      )}
    >
      {options.map((option) => (
        <Radio
          key={option.value}
          value={String(option.value)}
          className={cx(
            'inline-flex items-center justify-center whitespace-nowrap rounded-sm font-medium transition-colors',
            'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
            SEGMENT_SIZES[size],
            option.value === value
              ? 'bg-panel-strong text-text shadow-[inset_0_0_0_1px_var(--color-border)]'
              : 'text-text-muted hover:bg-hover-bg hover:text-text',
          )}
        >
          {option.label}
        </Radio>
      ))}
    </RadioGroup>
  );
}

// ─── Drawer (right-hand sheet) ───────────────────────────────────────────────
const DRAWER_WIDTHS = {
  md: 'sm:max-w-md',
  lg: 'sm:max-w-lg',
  xl: 'sm:max-w-[60rem]',
} as const;

/**
 * Right-hand sheet: full width on mobile, `width` from `sm`.
 * Slides in; with reduced motion it fades instead.
 */
export function Drawer({
  open,
  onOpenChange,
  title,
  description,
  width,
  children,
  footer,
  bodyScroll = true,
  finalFocus,
}: {
  open: boolean;
  onOpenChange: (open: boolean, eventDetails: DialogOpenChangeDetails) => void;
  title: ReactNode;
  description?: ReactNode;
  width: 'md' | 'lg' | 'xl';
  children: ReactNode;
  footer?: ReactNode;
  /** Set false when the drawer content owns its scroll containers. */
  bodyScroll?: boolean;
  /** Optional focus owner for workflows opened without a Dialog.Trigger. */
  finalFocus?: DialogFinalFocusOption;
}) {
  const focus = useDialogFinalFocus(finalFocus);
  return (
    <Dialog
      open={open}
      container={typeof document === 'undefined' ? undefined : document.body}
      onOpenChange={(nextOpen, details) => {
        focus.captureInteraction(details);
        onOpenChange(nextOpen, details);
      }}
    >
      <DialogBackdrop className="fixed inset-0 z-40 bg-drawer-backdrop transition-opacity duration-200 ease-out data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <DialogContent
        ref={focus.ref}
        finalFocus={focus.finalFocus}
        className={cx(
          'fixed inset-y-0 right-0 z-50 flex w-full flex-col overflow-x-hidden bg-bg-sub border-l border-subtle-strong shadow-overlay outline-none',
          'duration-200 ease-out',
          'motion-safe:transition-transform motion-safe:data-[ending-style]:translate-x-full motion-safe:data-[starting-style]:translate-x-full',
          'motion-reduce:transition-opacity motion-reduce:data-[ending-style]:opacity-0 motion-reduce:data-[starting-style]:opacity-0',
          DRAWER_WIDTHS[width],
        )}
      >
        <div className="flex items-start justify-between gap-3 px-4 py-3 border-b border-subtle">
          <div className="min-w-0">
            <DialogTitle className="text-title-section text-text">
              {title}
            </DialogTitle>
            {description ? (
              <DialogDescription className="mt-0.5 text-body-sm text-text-muted">
                {description}
              </DialogDescription>
            ) : null}
          </div>
          <DialogClose
            aria-label="Close"
            className={cx(
              'inline-flex shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors',
              'h-11 w-11 md:h-8 md:w-8 -mr-2 md:mr-0 hover:bg-overlay-5 hover:text-text',
              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
            )}
          >
            <X className="w-4 h-4" aria-hidden="true" />
          </DialogClose>
        </div>
        <div
          className={cx(
            'flex-1 min-h-0',
            bodyScroll ? 'overflow-y-auto' : 'overflow-hidden',
          )}
        >
          {children}
        </div>
        {footer ? (
          <div className="px-4 py-3 border-t border-subtle flex flex-wrap items-center justify-end gap-2">
            {footer}
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

// ─── Notice ──────────────────────────────────────────────────────────────────
type NoticeTone = 'info' | 'success' | 'warning' | 'danger';
/**
 * - `inline` (default): a well inside a card — tone/8 fill, no border, 14px
 *   icon. Use it inside the object that owns the problem.
 * - `banner`: the page-level incident line (at most one per page) — tone/8
 *   fill, a uniform 1px tone/45 line, 16px icon, title + short summary and
 *   at most one action. Collapse lists
 *   into a sentence.
 */
type NoticeVariant = 'inline' | 'banner';

const NOTICE_FILL: Record<NoticeTone, string> = {
  info: 'bg-overlay-3',
  success: 'bg-overlay-3',
  warning: 'bg-warn/8',
  danger: 'bg-danger/8',
};
const NOTICE_BORDER: Record<NoticeTone, string> = {
  info: 'border-subtle',
  success: 'border-subtle',
  warning: 'border-warn/45',
  danger: 'border-danger/45',
};
// `info` is neutral: there is no blue in the system.
const NOTICE_ICON: Record<
  NoticeTone,
  { Icon: typeof Info; className: string }
> = {
  info: { Icon: Info, className: 'text-text-muted' },
  success: { Icon: CircleCheck, className: 'text-traffic-success-text' },
  warning: { Icon: TriangleAlert, className: 'text-warn-text' },
  danger: { Icon: CircleAlert, className: 'text-danger-text' },
};

export function Notice({
  tone = 'info',
  variant = 'inline',
  title,
  children,
  action,
  className,
  role,
}: {
  tone?: NoticeTone;
  variant?: NoticeVariant;
  title?: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
  role?: 'alert' | 'status';
}) {
  const banner = variant === 'banner';
  const { Icon, className: iconClass } = NOTICE_ICON[tone];
  return (
    <div
      className={cx(
        'flex gap-2.5 text-body text-text-muted',
        banner
          ? cx(
              'flex-wrap items-center rounded-md border px-4 py-3 sm:flex-nowrap',
              NOTICE_BORDER[tone],
            )
          : 'flex-col rounded-sm p-3 sm:flex-row sm:items-start',
        NOTICE_FILL[tone],
        className,
      )}
      data-tone={tone}
      role={role ?? (tone === 'danger' ? 'alert' : 'status')}
    >
      <div
        className={cx(
          // Phones: the text takes the full row and the action drops under it.
          'flex min-w-0 flex-1 gap-2.5',
          banner ? 'items-center max-sm:basis-full' : 'items-start',
        )}
      >
        <Icon
          aria-hidden="true"
          strokeWidth={1.75}
          className={cx(
            'shrink-0',
            banner ? 'size-4' : 'mt-0.5 size-3.5',
            iconClass,
          )}
        />
        <div className={cx('min-w-0', banner && 'sm:truncate')}>
          {title ? (
            <span
              className={cx(
                'font-semibold text-text',
                banner ? 'mr-1.5' : 'block mb-0.5',
              )}
            >
              {title}
            </span>
          ) : null}
          {children ? (
            banner ? (
              <span>{children}</span>
            ) : (
              <div>{children}</div>
            )
          ) : null}
        </div>
      </div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </div>
  );
}

// ─── Input + Select base classes ─────────────────────────────────────────────
// Phones: every field is at least a 40px touch target, like every Button.
const INPUT_BASE_CLASS =
  'w-full px-2.5 text-sm bg-input-bg border border-subtle-strong rounded-sm text-text placeholder:text-text-faint transition-colors max-md:min-h-10 ' +
  'focus:border-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1 disabled:control-disabled disabled:placeholder:text-text-disabled';
/** 36px (md) text input / select trigger. */
export const INPUT_CLASS = `${INPUT_BASE_CLASS} h-9`;
/** 32px (sm) text input / select trigger for toolbars and dense forms. */
export const INPUT_SM_CLASS = `${INPUT_BASE_CLASS} h-8`;
