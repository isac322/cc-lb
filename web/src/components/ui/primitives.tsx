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
import {
  FieldDescription,
  FieldError,
  FieldLabel,
  Field as SdkField,
} from '@ui-sdk/react/field';
import { Input } from '@ui-sdk/react/input';
import { usePart, usePrimitive } from '@ui-sdk/react/primitive';
import {
  createRadioGroupController,
  Radio,
  RadioGroup,
} from '@ui-sdk/react/radio';
import { Textarea } from '@ui-sdk/react/textarea';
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
  Fragment,
  type HTMLAttributes,
  type InputHTMLAttributes,
  isValidElement,
  type ReactElement,
  type ReactNode,
  type Ref,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

import { useShellTitle } from '../layout/shellTitle';
import { isMouseClick } from './rowLink';
import { useStrayPress } from './strayPress';
import { useOverflows } from './useOverflows';

// ─── classnames helper ───────────────────────────────────────────────────────
export function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

// ─── Card ────────────────────────────────────────────────────────────────────
/** Groups one object. It has no box: it sits directly on the sheet. */
/**
 * Text that may turn semibold when chosen: it always takes the room of its
 * heavier form, so choosing it moves nothing.
 */
export function SteadyLabel({
  text,
  className,
}: {
  text: string;
  className?: string;
}) {
  return (
    <span
      data-text={text}
      className={cx(
        'grid *:[grid-area:1/1] after:invisible after:font-semibold after:[grid-area:1/1] after:content-[attr(data-text)]',
        className,
      )}
    >
      <span>{text}</span>
    </span>
  );
}

export function Card({ className, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('glass rounded-md', className)} {...rest} />;
}
export function CardBody({
  className,
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return <div className={cx('py-3', className)} {...rest} />;
}

// ─── Button ──────────────────────────────────────────────────────────────────
/**
 * - `primary`: one per view, the commit action (Save, Create, Continue):
 *   solid accent with accent-ink text.
 * - `secondary`: the default; raise fill, no border.
 * - `ghost`: text only. Tertiary and in-row actions.
 * - `danger`: quiet red text. Deleting belongs in an overflow menu first.
 * - `danger-solid`: only the confirm button of a destructive dialog.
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
  /** Busy: keeps its look and its focus, and ignores presses. */
  loading?: boolean;
}
const BTN_VARIANTS: Record<ButtonVariant, string> = {
  primary: 'bg-accent border-transparent text-accent-ink hover:bg-accent-hover',
  secondary: 'bg-raise border-transparent text-text hover:bg-raise-2',
  ghost:
    'border-transparent text-text-muted hover:bg-overlay-5 hover:text-text',
  danger: 'border-transparent text-danger-text hover:bg-danger/10',
  'danger-solid':
    'bg-danger-solid border-transparent text-white hover:bg-danger-solid-hover',
};
const BTN_SIZES: Record<ButtonSize, string> = {
  sm: 'h-7 px-2.5 text-[0.8125rem] gap-1.5 [&_svg]:size-3.5',
  md: 'h-8 px-3 text-sm gap-1.5 [&_svg]:size-4',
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
    // The transparent border turns into a visible edge in forced colors.
    'inline-flex items-center justify-center rounded-sm border font-medium whitespace-nowrap transition-colors select-none press [&_svg]:shrink-0',
    // Below `lg` every button is a 44px touch target.
    'max-lg:min-h-11 max-lg:min-w-11',
    // A label wraps only when it is wider than its container (large text).
    'max-w-full shrink-0 max-sm:h-auto max-sm:py-1.5 max-sm:whitespace-normal',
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
  // cc-lb owns the loading state. Keep caller click handlers out of the SDK's
  // async action wrapper.
  return (
    <SdkButton
      type={type}
      className={cx(
        buttonClassName(look, size),
        fullWidth ? 'w-full' : '',
        className,
      )}
      {...rest}
      disabled={loading || disabled}
      focusableWhenDisabled={loading}
      aria-busy={loading ? true : ariaBusy}
      render={
        onClick ? <button onClick={loading ? undefined : onClick} /> : undefined
      }
    >
      {loading ? <Spinner className="w-3 h-3" /> : iconLeft}
      {children}
      {iconRight}
    </SdkButton>
  );
}

/**
 * Icon-only button. `label` is required: it is the accessible name and the
 * tooltip. Below `lg` the hit area is 44×44 for touch; from `lg` up it is
 * 32×32. The glyph is 16px regardless of the icon's own size classes.
 */
export function IconButton({
  tooltipSide,
  'aria-describedby': describedBy,
  ...props
}: ButtonProps & {
  label: string;
  tooltipSide?: 'top' | 'right' | 'bottom' | 'left';
}) {
  return (
    <Hint label={props.label} side={tooltipSide} showsName>
      <IconButtonFace {...props} describedBy={describedBy} />
    </Hint>
  );
}

function IconButtonFace({
  className,
  children,
  label,
  describedBy,
  type,
  loading = false,
  disabled,
  onClick,
  ...rest
}: ButtonProps & { label: string; describedBy: string | undefined }) {
  return (
    <SdkButton
      {...rest}
      type={type}
      aria-label={label}
      // The tooltip repeats the name, so it does not describe the button.
      aria-describedby={describedBy}
      className={cx(
        'inline-flex shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors press [&_svg]:size-4 [&_svg]:shrink-0',
        'h-11 w-11 lg:h-8 lg:w-8 hover:bg-overlay-5 hover:text-text',
        'disabled:control-disabled aria-busy:cursor-progress',
        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        className,
      )}
      disabled={loading || disabled}
      focusableWhenDisabled={loading}
      aria-busy={loading || undefined}
      render={
        onClick ? <button onClick={loading ? undefined : onClick} /> : undefined
      }
    >
      {loading ? <Spinner className="size-4" /> : children}
    </SdkButton>
  );
}

// ─── Badge ───────────────────────────────────────────────────────────────────
/**
 * 20px sentence-case tag for the few facts that are not a sentence. `accent`
 * is a neutral outlined chip; tones are tone/12 fills. `mono` is for machine
 * strings (model IDs, key IDs) only. Healthy states are shown by omission.
 */
type BadgeTone = 'neutral' | 'accent' | 'ok' | 'warn' | 'danger' | 'mono';
const BADGE_TONES: Record<BadgeTone, string> = {
  neutral: 'bg-overlay-5 text-text-muted text-caption font-medium',
  accent: 'border border-subtle-strong text-text text-caption font-medium',
  ok: 'bg-overlay-5 text-text-muted text-caption font-medium',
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
  live: 'text-traffic-success-text',
  warn: 'text-warn-text',
  danger: 'text-danger-text',
};
/** Dot + phrase. A normal state (`ok`, `live`) is green; the word says which. */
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
        'inline-flex min-h-5 min-w-0 items-center gap-1.5 text-label',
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
 * Quiet empty state on the section's own left edge: what the thing is and the
 * first step. Inside a section that already explains itself, `title` is enough.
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
    <div className="flex flex-col items-start py-6 text-left">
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
        <p className="mt-1 text-body-sm text-text-muted max-w-[65ch]">
          {description}
        </p>
      ) : null}
      {action ? <div className="mt-3">{action}</div> : null}
    </div>
  );
}

// ─── Modal ────────────────────────────────────────────────────────────────────
type DialogInteraction = 'mouse' | 'touch' | 'pen' | 'keyboard' | '';
export type DialogFinalFocusOption =
  | boolean
  | RefObject<HTMLElement | null>
  | ((
      interaction: DialogInteraction,
    ) => boolean | HTMLElement | null | undefined)
  | ((interaction: DialogInteraction) => void);

/** The element to return to; a menu item is gone by then, its button is not. */
function currentOpener(): Element | null {
  const active = document.activeElement;
  const menu = active?.closest('[role="menu"]');
  if (!menu?.id) return active;
  return document.querySelector(`[aria-controls="${CSS.escape(menu.id)}"]`);
}

function useDialogBindings(
  open: boolean,
  target: DialogFinalFocusOption | undefined,
  onOpenChange: (open: boolean, details: DialogOpenChangeDetails) => void,
  preventDismiss = false,
) {
  const latestTarget = useRef(target);
  const interaction = useRef<DialogInteraction>('');
  const isStrayPress = useStrayPress(open);
  // Read while rendering: by the time the content mounts, the SDK has moved
  // focus into it.
  const wasOpen = useRef(false);
  const openerRef = useRef<Element | null>(null);
  if (open && !wasOpen.current && typeof document !== 'undefined') {
    openerRef.current = currentOpener();
  }
  wasOpen.current = open;
  useLayoutEffect(() => {
    latestTarget.current = target;
  }, [target]);

  // An SDK focus function can pick an element but cannot dynamically opt out
  // of restoration. Window swaps use that opt-out so the next dialog can take
  // focus without sending it through the underlying trigger.
  const ref = useCallback((content: HTMLDivElement | null) => {
    if (!content) return;
    const doc = content.ownerDocument;
    const opener = openerRef.current;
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
    root: {
      container: typeof document === 'undefined' ? undefined : document.body,
      dismissible: !preventDismiss,
      onOpenChange(nextOpen: boolean, details: DialogOpenChangeDetails) {
        if (!nextOpen && (preventDismiss || isStrayPress(details))) {
          details.cancel();
          return;
        }
        const { source } = details;
        interaction.current =
          source === 'mouse' ||
          source === 'touch' ||
          source === 'pen' ||
          source === 'keyboard'
            ? source
            : '';
        onOpenChange(nextOpen, details);
      },
    },
    content: {
      finalFocus,
      ref: typeof target === 'function' ? ref : undefined,
    },
  };
}

const MODAL_BACKDROP_CLASS =
  'fixed inset-0 z-50 bg-modal-backdrop transition-opacity duration-150 ease-out motion-reduce:transition-none data-[ending-style]:opacity-0 data-[starting-style]:opacity-0';
// Toasts rise above whatever carries `data-toast-clear` (kit/toastClearance).
const MODAL_FOOTER_CLASS = cx(
  'px-5 py-3 border-t border-subtle flex flex-wrap md:flex-nowrap items-center justify-end gap-2 min-h-[3.5rem]',
  // A button that names a long object wraps beside Cancel, never past the edge.
  '[&>button]:whitespace-normal [&>button]:wrap-anywhere md:[&>button]:max-w-3/4',
  'sm:[&>button]:h-auto sm:[&>button]:py-1 lg:[&>button]:min-h-8',
);
const OVERLAY_CLOSE_CLASS =
  'inline-flex h-11 w-11 -mr-2 shrink-0 items-center justify-center rounded-sm text-text-muted transition-colors press hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 disabled:control-disabled lg:-mr-1.5 lg:h-8 lg:w-8';

const EMPTY_FIELD_SELECTOR =
  'input:not([type="hidden"], [type="checkbox"], [type="radio"], [type="file"], [type="search"]):placeholder-shown, input:not([type="hidden"], [type="checkbox"], [type="radio"], [type="file"], [type="search"], [placeholder])[value=""], textarea:placeholder-shown';

/** `title` for an editor of something that exists, whose empty fields are optional. */
type OpeningFocus = 'field' | 'title';

/**
 * Where focus lands when a dialog or drawer opens: a field the content focused
 * itself, else the first empty field, else the title (read-only content). A
 * search box filters the content and is not a field to fill in.
 */
function useOpeningFocus(opening: OpeningFocus) {
  const titleRef = useRef<HTMLHeadingElement>(null);
  const initialFocus = useCallback(() => {
    const title = titleRef.current;
    const content = title?.closest<HTMLElement>('[role="dialog"]');
    if (!content) return title;
    const active = content.ownerDocument.activeElement;
    if (active instanceof HTMLElement && content.contains(active)) {
      if (active !== content) return active;
    }
    if (opening === 'title') return title;
    for (const field of content.querySelectorAll<HTMLElement>(
      EMPTY_FIELD_SELECTOR,
    )) {
      if (!field.matches(':disabled, [readonly]')) return field;
    }
    return title;
  }, [opening]);
  return { titleRef, initialFocus };
}

/**
 * The scrolling body of a dialog or drawer. While its content overflows it is
 * a named Tab stop, so text without any control can be scrolled by keyboard.
 */
function ScrollBody({
  ref,
  className,
  ...rest
}: HTMLAttributes<HTMLDivElement> & {
  ref?: RefObject<HTMLDivElement | null>;
}) {
  const ownRef = useRef<HTMLDivElement>(null);
  const bodyRef = ref ?? ownRef;
  const overflows = useOverflows(bodyRef, 'y');
  return (
    <div
      ref={bodyRef}
      {...rest}
      {...(overflows
        ? { role: 'region', 'aria-label': 'Dialog content', tabIndex: 0 }
        : undefined)}
      className={cx(
        'min-h-0 overflow-y-auto focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2',
        className,
      )}
    />
  );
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
  opening = 'field',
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
  opening?: OpeningFocus;
}) {
  const bodyRef = useRef<HTMLDivElement>(null);
  const dialog = useDialogBindings(
    open,
    finalFocus,
    onOpenChange,
    preventDismiss,
  );
  const { titleRef, initialFocus } = useOpeningFocus(opening);
  useEffect(() => {
    if (!open || scrollResetKey === undefined) return;
    if (bodyRef.current) bodyRef.current.scrollTop = 0;
  }, [open, scrollResetKey]);

  const positionClass =
    layout === 'wizard'
      ? cx(
          'h-dvh w-full max-w-none rounded-none border-0',
          'md:h-[min(38rem,calc(100dvh-3rem))] md:w-full md:rounded-lg md:border',
          MODAL_WIZARD_SIZE_CLASS[size],
        )
      : cx(
          'w-full max-h-[calc(100dvh-2rem)] rounded-lg border md:max-h-[min(82dvh,44rem)]',
          MODAL_AUTO_SIZE_CLASS[size],
        );

  return (
    <Dialog open={open} {...dialog.root}>
      <DialogBackdrop className={MODAL_BACKDROP_CLASS} />
      <DialogViewport
        data-slot="dialog-viewport"
        className={cx(
          'fixed inset-0 z-50 flex items-center justify-center',
          layout === 'wizard' ? 'p-0 md:p-6' : 'p-4 md:p-6',
        )}
      >
        <DialogContent
          initialFocus={initialFocus}
          {...dialog.content}
          data-dialog-layout={layout}
          data-dialog-size={size}
          className={cx(
            'relative outline-none surface-overlay border-subtle',
            'grid grid-cols-[minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden wrap-break-word',
            'transition-[opacity,transform] duration-150 ease-out motion-reduce:transition-none',
            'data-[ending-style]:opacity-0 data-[starting-style]:opacity-0',
            'motion-safe:data-[ending-style]:scale-95 motion-safe:data-[starting-style]:scale-95',
            positionClass,
          )}
        >
          <div
            data-slot="dialog-header"
            className="flex items-start justify-between gap-3 px-5 pt-2 pb-2 lg:pt-4 lg:pb-3"
          >
            {/* The insets centre the title's first line on the close button. */}
            <div className="min-w-0 pt-2.5 pb-1 lg:pt-1 lg:pb-0">
              <DialogTitle
                ref={titleRef}
                tabIndex={-1}
                className="rounded-xs text-title-section text-text outline-none focus-visible:outline-2"
              >
                {title}
              </DialogTitle>
              {description ? (
                <DialogDescription className="mt-1 text-body-sm text-text-muted">
                  {description}
                </DialogDescription>
              ) : null}
            </div>
            <DialogClose
              aria-label="Close dialog"
              disabled={preventDismiss}
              aria-disabled={preventDismiss || undefined}
              className={OVERLAY_CLOSE_CLASS}
            >
              <X className="w-4 h-4" />
            </DialogClose>
          </div>
          {layout === 'wizard' ? (
            <div
              ref={bodyRef}
              data-slot="dialog-body"
              className="min-h-0 flex flex-col md:flex-row overflow-hidden border-t border-subtle"
            >
              {children}
            </div>
          ) : (
            <ScrollBody
              ref={bodyRef}
              data-slot="dialog-body"
              className="px-5 pt-1 pb-5"
            >
              {children}
            </ScrollBody>
          )}
          {footer ? (
            <div
              data-slot="dialog-footer"
              data-toast-clear=""
              className={MODAL_FOOTER_CLASS}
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
  footerStart,
  initialFocus = destructive ? 'cancel' : 'confirm',
  confirmDescribedBy,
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
  /** Left side of the footer (a safer alternative); its own row on phones. */
  footerStart?: ReactNode;
  /**
   * The button that takes focus on open. A destructive confirm must not be one
   * stray Enter away, so it defaults to Cancel there and to confirm otherwise.
   */
  initialFocus?: 'cancel' | 'confirm';
  /** ID of the text that explains the confirm button, e.g. why it is disabled. */
  confirmDescribedBy?: string;
}) {
  const actionFocusRef = useRef<HTMLButtonElement>(null);
  const dialog = useDialogBindings(
    open,
    finalFocus,
    (nextOpen) => onOpenChange(nextOpen),
    pending,
  );
  // The SDK only provides a viewport for Dialog, so use its modal behavior
  // with the alertdialog role and no outside dismissal.
  return (
    <Dialog open={open} closeOnOutsidePress={false} {...dialog.root}>
      <DialogBackdrop className={MODAL_BACKDROP_CLASS} />
      <DialogViewport
        data-slot="dialog-viewport"
        className="fixed inset-0 z-50 flex items-center justify-center p-4 md:p-6"
      >
        <DialogContent
          render={<div role="alertdialog" />}
          initialFocus={() => actionFocusRef.current}
          {...dialog.content}
          data-dialog-size={size}
          className={cx(
            'relative w-full max-h-[calc(100dvh-2rem)] md:max-h-[min(76dvh,38rem)] outline-none',
            'surface-overlay border border-subtle rounded-lg grid grid-cols-[minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden wrap-break-word',
            'transition-[opacity,transform] duration-150 ease-out motion-reduce:transition-none',
            'data-[ending-style]:opacity-0 data-[starting-style]:opacity-0',
            'motion-safe:data-[ending-style]:scale-95 motion-safe:data-[starting-style]:scale-95',
            CONFIRM_SIZE_CLASS[size],
          )}
        >
          <div data-slot="dialog-header" className="px-5 pt-5">
            <DialogTitle className="text-title-section text-text">
              {title}
            </DialogTitle>
          </div>
          <ScrollBody data-slot="dialog-body" className="px-5 pt-2 pb-5">
            {description ? (
              <DialogDescription className="text-body text-text-muted">
                {description}
              </DialogDescription>
            ) : null}
            {children ? <div className="mt-3">{children}</div> : null}
          </ScrollBody>
          <div
            data-slot="dialog-footer"
            data-toast-clear=""
            className={MODAL_FOOTER_CLASS}
          >
            {footerStart ? (
              <div className="max-md:w-full md:mr-auto">{footerStart}</div>
            ) : null}
            <DialogClose
              className={buttonClassName()}
              disabled={pending}
              ref={initialFocus === 'cancel' ? actionFocusRef : undefined}
            >
              {cancelLabel}
            </DialogClose>
            <Button
              ref={initialFocus === 'confirm' ? actionFocusRef : undefined}
              aria-describedby={confirmDescribedBy}
              // A label that names its object may need a second line.
              className="h-auto! min-h-8 min-w-0 py-1 whitespace-normal!"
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

/** How long the pointer rests on a trigger before its hint opens. */
const HINT_DELAY_MS = 200;
const HINT_CLASS =
  'z-50 max-h-[var(--available-height)] max-w-xs overflow-y-auto px-2.5 py-1.5 text-body-sm rounded-sm glass-strong text-text';

/**
 * The hint of plain text. Text is no control, so it is no tooltip trigger
 * either: it has no accessible name, no focus and no press of its own, and a
 * click on it belongs to whatever holds it.
 */
function TextHint({
  label,
  side,
  children,
}: {
  label: ReactNode;
  side: 'top' | 'right' | 'bottom' | 'left';
  children: ReactElement<HTMLAttributes<HTMLElement>>;
}) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const later = (next: HTMLElement | null, delay: number) => {
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setAnchor(next), delay);
  };
  useEffect(() => () => clearTimeout(timer.current), []);
  // Long enough for the pointer to cross the gap to the hint.
  const leave = () => later(null, 100);
  return (
    <>
      {cloneElement(children, {
        onPointerEnter: (event) => {
          if (event.pointerType !== 'touch') {
            later(event.currentTarget, HINT_DELAY_MS);
          }
        },
        onPointerLeave: leave,
        // A press opens what holds the text; the hint must not lie over it.
        onPointerDown: () => {
          clearTimeout(timer.current);
          setAnchor(null);
        },
      })}
      {anchor && label ? (
        <Tooltip
          open
          container={document.body}
          type="description"
          onOpenChange={(next) => {
            if (!next) setAnchor(null);
          }}
        >
          <TooltipContent
            anchor={anchor}
            side={side}
            sideOffset={4}
            collisionPadding={5}
            className={HINT_CLASS}
            onPointerEnter={() => clearTimeout(timer.current)}
            onPointerLeave={leave}
          >
            {label}
          </TooltipContent>
        </Tooltip>
      ) : null}
    </>
  );
}

interface HintProps {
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
  /**
   * The label only shows the trigger's own name, so pressing the trigger
   * puts it away.
   */
  showsName?: boolean;
  /** A mouse click means something else here and puts the hint away. */
  ignoreMouseClick?: boolean;
}

export function Hint(props: HintProps) {
  const { children, label, side = 'top' } = props;
  const element = isValidElement<HTMLAttributes<HTMLElement>>(children)
    ? children
    : null;
  if (!element || element.type === Fragment) {
    return (
      <TextHint label={label} side={side}>
        <span>{children}</span>
      </TextHint>
    );
  }
  if (element.type === 'span') {
    return (
      <TextHint label={label} side={side}>
        {element}
      </TextHint>
    );
  }
  return <ControlHint {...props}>{element}</ControlHint>;
}

function ControlHint({
  label,
  children,
  side = 'top',
  stopClickPropagation = true,
  openOnFocus = true,
  openOnActivate = false,
  showsName = false,
  ignoreMouseClick = false,
}: HintProps & { children: ReactElement<HTMLAttributes<HTMLElement>> }) {
  const [open, setOpen] = useState(false);
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | undefined>(
    undefined,
  );
  const mouseOnlyHover = useRef(false);
  const touchPointer = useRef(false);
  // A toggle's hint goes with its pressed state.
  const pressed = children.props['aria-pressed'];
  const toggles = pressed !== undefined;
  const describesAction = openOnFocus && (toggles || !openOnActivate);
  const enabled = Boolean(label);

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
    }, HINT_DELAY_MS);
  }

  // Keep the same trigger mounted when focus opens its hint mid-press.
  return (
    <Tooltip
      open={enabled && open}
      container={typeof document === 'undefined' ? undefined : document.body}
      disabled={!enabled}
      delay={HINT_DELAY_MS}
      closeOnPress={false}
      type="description"
      onOpenChange={(next, details) => {
        // The SDK skips its delay for a warm group, and opens on any focus.
        // Hint always waits, and decides on focus below.
        if (
          next &&
          (details.reason === 'trigger-hover' ||
            details.reason === 'trigger-focus')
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
        render={children}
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
            ? (event) => {
                // Only the focus of a keyboard. After a tap the hint would open
                // under the finger and take the click from its own trigger.
                if (!event.currentTarget.matches(':focus-visible')) return;
                cancelPendingHover();
                mouseOnlyHover.current = false;
                setOpen(true);
              }
            : undefined
        }
        onClick={
          enabled
            ? (event) => {
                if (showsName || (ignoreMouseClick && isMouseClick(event))) {
                  cancelPendingHover();
                  setOpen(false);
                  return;
                }
                if (stopClickPropagation) event.stopPropagation();
                if (!openOnFocus || openOnActivate) {
                  cancelPendingHover();
                  mouseOnlyHover.current = false;
                  setOpen((current) =>
                    toggles ? !pressed : openOnFocus || !current,
                  );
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
          className={cx(
            HINT_CLASS,
            // On touch the button under the hint keeps its taps.
            describesAction && 'pointer-coarse:pointer-events-none',
          )}
        >
          {open ? label : null}
        </TooltipContent>
      ) : null}
    </Tooltip>
  );
}

// ─── PageHeader ──────────────────────────────────────────────────────────────
/**
 * Names the page in the shell's one h1 and renders what stays in the page: an
 * optional one-line description and the page actions.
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
  useShellTitle(typeof title === 'string' ? title : null);
  if (!description && !actions) return null;
  return (
    <header className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
      {description ? (
        <div className="min-w-0 max-w-[65ch] text-body text-text-muted">
          {description}
        </div>
      ) : (
        <span />
      )}
      {actions ? (
        <div className="flex flex-wrap items-center gap-2">{actions}</div>
      ) : null}
    </header>
  );
}

// ─── Section (used in pages) ─────────────────────────────────────────────────
export const SECTION_LINK_CLASS =
  'inline-flex items-center gap-1 rounded-sm text-body font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 min-h-6 max-lg:min-h-11';

/**
 * A titled page region with no box: the title, a faint context sentence on
 * the same baseline (`subtitle`), the action on the right, 12px to the
 * content. Sections are separated by 40px of space, not rules.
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
    <section className={cx('flex flex-col gap-3', className)}>
      {title || titleAddon || action ? (
        <header className="flex min-h-8 flex-wrap items-center justify-between gap-x-4 gap-y-1">
          {/* Phones: content-sized basis, so a long action wraps under the
              title instead of squeezing it. */}
          <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 gap-y-0.5 max-md:basis-auto">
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
                className="min-w-0 text-body text-text-faint"
                data-slot="section-subtitle"
              >
                {subtitle}
              </div>
            ) : null}
          </div>
          {action ? <div className="max-w-full shrink-0">{action}</div> : null}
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
/**
 * A 14px help glyph in a 24px box that takes 16px of the line; below `lg` it
 * answers to 44px.
 */
export const HELP_BUTTON_CLASS =
  'touch-target relative -m-1 inline-flex size-6 shrink-0 cursor-help items-center justify-center rounded-xs transition-colors focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-0';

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
        className={cx(HELP_BUTTON_CLASS, 'text-text-faint hover:text-text')}
      >
        <HelpCircle aria-hidden="true" className="h-3.5 w-3.5" />
      </button>
    </Hint>
  );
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
  const control =
    required &&
    isValidElement<{ required?: boolean; 'aria-required'?: boolean }>(
      children,
    ) &&
    (children.type === Input ||
      children.type === Textarea ||
      children.type === 'input' ||
      children.type === 'textarea')
      ? cloneElement(children, { required: true, 'aria-required': true })
      : children;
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
    <SdkField className="flex flex-col gap-1" invalid={Boolean(error)}>
      <div className="flex flex-col gap-1.5">
        {labelHelp ? (
          <div className="flex items-center gap-1.5">
            <FieldLabel className="text-label text-text-muted">
              {labelContent}
            </FieldLabel>
            <FieldLabelHelp label={`${label} info`} text={labelHelp} />
          </div>
        ) : (
          <FieldLabel className="text-label text-text-muted">
            {labelContent}
          </FieldLabel>
        )}
        {control}
      </div>
      {hint && !error ? (
        <FieldDescription
          id={hintId}
          render={<span />}
          className="text-caption text-text-faint"
        >
          {hint}
        </FieldDescription>
      ) : null}
      {error ? (
        <FieldError
          match
          id={errorId}
          render={<span />}
          className="text-caption text-danger-text"
        >
          {error}
        </FieldError>
      ) : null}
    </SdkField>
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
  loading = false,
  onChange,
  ...rest
}: Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'aria-label' | 'size'> &
  ToggleSwitchName & {
    description?: ReactNode;
    /** A write runs: it keeps its look and its focus, and ignores presses. */
    loading?: boolean;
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
  const inputId = id ?? (labelHelp ? autoId : undefined);
  const compact = variant === 'compact';
  const small = size === 'sm';
  const hasText = label != null || description != null;
  const control = usePrimitive(switchPrimitive, {
    checked,
    defaultChecked: defaultChecked ?? false,
    disabled: rest.disabled,
    onCheckedChange: (next, details) => {
      if (details.reason !== 'imperative') return;
      const input = inputRef.current;
      if (!input || loading || input.matches(':disabled')) {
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

  // The SDK's React Switch renders a button and a hidden input. Only bind
  // its controller here: the native checkbox owns focus and form events.
  const checkbox = usePart(
    control,
    'root',
    {},
    {
      ref: inputRef,
      render: ({ ref }, state) => (
        <input
          role="switch"
          {...rest}
          id={inputId}
          ref={ref}
          data-slot="switch"
          type="checkbox"
          {...(loading && { 'aria-busy': true, 'aria-disabled': true })}
          className="peer sr-only"
          checked={state.checked}
          onChange={(event) => {
            // React then puts the box back to `checked`.
            if (loading) return;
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
  const labelClassName = cx(
    small ? 'text-caption' : 'text-body-sm',
    rest.disabled
      ? 'text-text-disabled'
      : small
        ? 'text-text-muted'
        : 'text-text',
  );
  const descriptionContent = description ? (
    <span className="mt-0.5 block text-caption text-text-faint">
      {description}
    </span>
  ) : null;
  const rowClassName = cx(
    compact
      ? cx(
          'group/switch flex min-h-11 min-w-0 cursor-pointer items-center gap-2',
          small ? 'lg:min-h-6' : 'lg:min-h-8',
        )
      : cx(
          'group/switch flex min-h-11 min-w-0 cursor-pointer justify-between gap-4 py-2.5',
          description ? 'items-start' : 'items-center',
        ),
    rest.disabled && 'cursor-not-allowed',
    loading && 'cursor-progress',
    className,
  );
  const track = (
    <span
      className={cx(
        'relative inline-flex shrink-0',
        'h-5',
        compact || !description ? undefined : 'mt-0.5',
      )}
    >
      {checkbox}
      <span
        className={cx(
          'switch-track absolute left-0 rounded-full border border-subtle-strong bg-progress-track transition-[background-color,border-color,box-shadow] group-hover/switch:shadow-[0_0_0_3px_var(--color-overlay-5)] peer-disabled:shadow-none peer-checked:border-accent peer-checked:bg-accent peer-disabled:border-dashed peer-disabled:border-border-disabled peer-disabled:bg-transparent peer-checked:peer-disabled:border-border-disabled peer-checked:peer-disabled:bg-progress-track peer-focus-visible:outline-2 peer-focus-visible:outline-accent peer-focus-visible:outline-offset-2',
          small ? 'top-0.5 h-4 w-7' : 'top-0 h-5 w-9',
        )}
      />
      <span
        className={cx(
          'switch-thumb pointer-events-none absolute left-0.5 rounded-full bg-text-muted transition-transform motion-reduce:transition-none peer-checked:bg-accent-ink peer-disabled:bg-text-disabled peer-checked:peer-disabled:bg-text-disabled',
          small
            ? 'top-1 h-3 w-3 peer-checked:translate-x-3'
            : 'top-0.5 h-4 w-4 peer-checked:translate-x-4',
        )}
      />
      {/* The state as a word. The checkbox already carries it for assistive
          tech, so the words stay out of the accessible name. */}
      <span
        aria-hidden="true"
        className={cx(
          'hidden self-center text-left text-text-muted peer-checked:inline',
          small ? 'min-w-14 pl-9 text-caption' : 'min-w-17 pl-11 text-body',
        )}
      >
        On
      </span>
      <span
        aria-hidden="true"
        className={cx(
          'self-center text-left text-text-muted peer-checked:hidden',
          small ? 'min-w-14 pl-9 text-caption' : 'min-w-17 pl-11 text-body',
        )}
      >
        Off
      </span>
    </span>
  );
  if (labelHelp) {
    return (
      <div className={rowClassName}>
        {hasText ? (
          <div className="min-w-0">
            {label != null ? (
              <div className={cx('flex items-center gap-1.5', labelClassName)}>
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
            {descriptionContent}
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
            <span className={cx('block', labelClassName)}>{label}</span>
          ) : null}
          {descriptionContent}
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

/** 32px (md) / 28px (sm) segments; 44px below `lg` for touch. */
const SEGMENT_SIZES = {
  sm: 'min-h-11 min-w-11 lg:min-h-7 lg:min-w-0 px-2.5 text-[0.8125rem]',
  md: 'min-h-11 min-w-11 lg:min-h-8 lg:min-w-0 px-3 text-sm',
} as const;

/**
 * Single-choice segmented control (ARIA radiogroup): text options; the chosen
 * one has the fill and accent line of a chosen tab. It is a filter or a mode,
 * not a place, so it is no `gate`. Arrow keys move and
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
        'inline-flex max-w-full flex-wrap items-center gap-0.5',
        className,
      )}
    >
      {options.map((option) => (
        <Radio
          key={option.value}
          value={String(option.value)}
          className={cx(
            'segment press inline-flex max-w-full shrink-0 items-center justify-center whitespace-nowrap rounded-xs font-medium transition-colors max-sm:whitespace-normal',
            'focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
            SEGMENT_SIZES[size],
            option.value === value
              ? 'bg-(--color-place) text-text'
              : 'text-text-muted hover:bg-hover-bg hover:text-text',
          )}
        >
          {option.label}
        </Radio>
      ))}
    </RadioGroup>
  );
}

// ─── Drawer (edge sheet) ──────────────────────────────────────────────────────
const DRAWER_WIDTHS = {
  md: 'sm:max-w-md',
  lg: 'sm:max-w-lg',
  xl: 'sm:max-w-[60rem]',
} as const;

/**
 * Sheet from the right edge: full width on mobile, `width` from `sm`. With
 * `side="bottom"` it rises from the bottom, as tall as its content.
 * Slides in; with reduced motion it fades instead.
 */
export function Drawer({
  open,
  onOpenChange,
  title,
  description,
  side = 'right',
  width,
  children,
  footer,
  bodyScroll = true,
  finalFocus,
  opening = 'field',
}: {
  open: boolean;
  onOpenChange: (open: boolean, eventDetails: DialogOpenChangeDetails) => void;
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  /** Set false when the drawer content owns its scroll containers. */
  bodyScroll?: boolean;
  /** Optional focus owner for workflows opened without a Dialog.Trigger. */
  finalFocus?: DialogFinalFocusOption;
  opening?: OpeningFocus;
} & (
  | { side?: 'right'; width: keyof typeof DRAWER_WIDTHS }
  | { side: 'bottom'; width?: undefined }
)) {
  const dialog = useDialogBindings(open, finalFocus, onOpenChange);
  const { titleRef, initialFocus } = useOpeningFocus(opening);
  return (
    <Dialog open={open} {...dialog.root}>
      <DialogBackdrop className="fixed inset-0 z-40 bg-drawer-backdrop transition-opacity duration-200 ease-out data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <DialogContent
        initialFocus={initialFocus}
        {...dialog.content}
        className={cx(
          'fixed z-50 flex w-full flex-col overflow-x-hidden wrap-break-word surface-overlay border-subtle outline-none',
          'duration-200 ease-out',
          'motion-safe:transition-transform',
          'motion-reduce:transition-opacity motion-reduce:data-[ending-style]:opacity-0 motion-reduce:data-[starting-style]:opacity-0',
          side === 'bottom'
            ? 'inset-x-0 bottom-0 mx-auto max-h-[calc(100dvh-1rem)] max-w-2xl rounded-t-[10px] motion-safe:data-[ending-style]:translate-y-full motion-safe:data-[starting-style]:translate-y-full'
            : cx(
                'inset-y-0 right-0 border-l motion-safe:data-[ending-style]:translate-x-full motion-safe:data-[starting-style]:translate-x-full',
                width && DRAWER_WIDTHS[width],
              ),
        )}
      >
        <div className="flex items-start justify-between gap-3 px-4 py-1.5 border-b border-subtle lg:py-3">
          <div className="min-w-0 pt-2.5 pb-1.5 lg:pt-1 lg:pb-0">
            <DialogTitle
              ref={titleRef}
              tabIndex={-1}
              className="rounded-xs text-title-section text-text outline-none focus-visible:outline-2"
            >
              {title}
            </DialogTitle>
            {description ? (
              <DialogDescription className="mt-1 text-body-sm text-text-muted">
                {description}
              </DialogDescription>
            ) : null}
          </div>
          <DialogClose aria-label="Close" className={OVERLAY_CLOSE_CLASS}>
            <X className="w-4 h-4" aria-hidden="true" />
          </DialogClose>
        </div>
        {bodyScroll ? (
          <ScrollBody className="flex-1">{children}</ScrollBody>
        ) : (
          <div className="min-h-0 flex-1 overflow-hidden">{children}</div>
        )}
        {footer ? (
          <div
            data-toast-clear=""
            className="px-4 py-3 border-t border-subtle flex flex-wrap items-center justify-end gap-2"
          >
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
 * A raised block: the icon carries the tone, the words carry the meaning, the
 * action sits on the right.
 * - `inline` (default): title above its explanation, beside what it is about.
 * - `banner`: title and summary run on as one sentence (one per page).
 */
type NoticeVariant = 'inline' | 'banner';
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
        // The transparent border turns into a visible edge in forced colors.
        'surface-raise flex gap-x-4 gap-y-3 rounded-md border border-transparent px-4 py-3 text-body text-text-muted',
        banner
          ? 'flex-wrap items-center sm:flex-nowrap'
          : 'flex-col sm:flex-row sm:items-center',
        className,
      )}
      data-tone={tone}
      role={role ?? (tone === 'danger' ? 'alert' : 'status')}
    >
      <div
        className={cx(
          // Phones: the text takes the full row and the action drops under it.
          'flex min-w-0 flex-1 items-start gap-3',
          banner && 'max-sm:basis-full',
        )}
      >
        <Icon
          aria-hidden="true"
          strokeWidth={1.75}
          className={cx('mt-0.5 size-4 shrink-0', iconClass)}
        />
        <div className="min-w-0">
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
      {action ? <div className="max-w-full shrink-0">{action}</div> : null}
    </div>
  );
}

// ─── Input + Select base classes ─────────────────────────────────────────────
// Below `lg` every field is a 44px touch target, like every Button.
const INPUT_BASE_CLASS =
  'w-full px-2.5 text-sm bg-input-bg border border-subtle-strong rounded-sm text-text placeholder:text-text-faint transition-colors max-lg:min-h-11 ' +
  'aria-invalid:border-danger focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 disabled:control-disabled disabled:placeholder:text-text-disabled';
/** 32px text input / select trigger for forms. */
export const INPUT_CLASS = `${INPUT_BASE_CLASS} h-8`;
/** 32px text input / select trigger for toolbars. */
export const INPUT_SM_CLASS = `${INPUT_BASE_CLASS} h-8`;
