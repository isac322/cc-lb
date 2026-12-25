import { Button as SdkButton } from '@ui-sdk/react/button';
import { Check, ChevronLeft, ChevronRight, Copy, Trash2 } from 'lucide-react';
import {
  type HTMLAttributes,
  type ReactNode,
  useContext,
  useEffect,
  useId,
  useRef,
} from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { SplitPaneContext } from './PageFrame';
import {
  Button,
  cx,
  IconButton,
  Skeleton,
  Spinner,
  ToggleSwitch,
} from './primitives';

/**
 * One object, laid out the same everywhere: header (mark, name, plan or kind,
 * switch, overflow menu), one status sentence, a notice that holds the fix,
 * then sections 40px apart. The pane is the scroll container
 * and nothing in it is pinned, so focus is never covered. The body is the
 * `detail` size container.
 */

/** The sheet padding, shared by the header and the body. */
const PANE_INSET_CLASS = 'px-4 md:px-6 lg:px-7';

let pendingTitleFocus: string | null = null;

/**
 * Opening an object moves focus to its title: at once if that object is
 * already on screen, otherwise as soon as its `DetailHeader` mounts.
 */
export function focusDetailTitle(id: string) {
  const title = document.querySelector<HTMLElement>(
    `[data-detail-title="${CSS.escape(id)}"]`,
  );
  pendingTitleFocus = title ? null : id;
  title?.focus({ preventScroll: true });
}

export function DetailPane({
  header,
  notices,
  children,
  className,
  ...rest
}: {
  header: ReactNode;
  /** Incident notices and page-level actions, above the first section. */
  notices?: ReactNode;
  children: ReactNode;
} & Omit<HTMLAttributes<HTMLElement>, 'children'>) {
  return (
    <section
      {...rest}
      data-detail-pane=""
      className={cx(
        '@container relative flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto',
        className,
      )}
    >
      {header}
      <div
        className={cx(
          '@container/detail flex flex-col pb-10 lg:pb-14',
          PANE_INSET_CLASS,
        )}
      >
        {notices ? (
          <div data-detail-notices="" className="mb-5 flex flex-col gap-2">
            {notices}
          </div>
        ) : null}
        <div className="flex min-w-0 flex-col gap-10">{children}</div>
      </div>
    </section>
  );
}

/**
 * The object's header: an optional back link on its own row, then mark, name
 * and plan on the left, switch and overflow menu on the right, then one status
 * sentence. With `menu`, copying the ID and deleting live in that menu;
 * without it the header shows the ID line and a Delete button itself.
 */
export function DetailHeader({
  backLabel,
  onBack,
  title,
  titleId,
  logo,
  kind,
  badge,
  status,
  statusSentence,
  meta,
  id,
  idLabel,
  enabled,
  onEnabledChange,
  enabledDisabled,
  enabledLoading,
  switchLabel = 'Enabled',
  pendingLabel,
  actions,
  menu,
  onDelete,
  deleteDisabled,
  deleting,
}: {
  /** `All upstreams` / `All principals`. */
  backLabel: string;
  onBack: () => void;
  title: ReactNode;
  titleId: string;
  /** Provider mark or avatar before the name. */
  logo?: ReactNode;
  /** Plan or kind in faint text after the name: "Claude Max", "Service". */
  kind?: ReactNode;
  badge?: ReactNode;
  /** At most one exception status, beside the badge. */
  status?: ReactNode;
  /** The answer in one sentence: "Serving 14 principals. ..." */
  statusSentence?: ReactNode;
  /** Muted facts before the ID, joined with ` · `. */
  meta?: ReactNode[];
  id: string;
  /** Noun for the copy toast, e.g. `Upstream ID`. */
  idLabel: string;
  /** Leave out with `onEnabledChange` for objects that have no switch. */
  enabled?: boolean;
  onEnabledChange?: (next: boolean) => void;
  enabledDisabled?: boolean;
  /** The switch's write runs: it keeps focus and ignores presses. */
  enabledLoading?: boolean;
  /** Accessible name of the switch: what it turns on. */
  switchLabel?: string;
  /** `Enabling...` / `Disabling...` while the toggle is in flight. */
  pendingLabel?: string | null;
  /** The frequent actions, as buttons. On a narrow pane they get their own row. */
  actions?: ReactNode;
  /** An `OverflowMenu`: copy ID, view in Audit, turn off, delete. */
  menu?: ReactNode;
  onDelete?: () => void;
  deleteDisabled?: boolean;
  deleting?: boolean;
}) {
  const panes = useContext(SplitPaneContext);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const { copied, copy } = useCopyButton();
  useEffect(() => {
    if (pendingTitleFocus === null) return;
    if (pendingTitleFocus === id) {
      titleRef.current?.focus({ preventScroll: true });
    }
    pendingTitleFocus = null;
  }, [id]);
  const facts = (meta ?? []).filter(
    (fact) => fact != null && fact !== false && fact !== '',
  );
  return (
    <header
      data-detail-header=""
      className={cx('shrink-0 pt-4 pb-5 md:pt-6', PANE_INSET_CLASS)}
    >
      {panes?.sideBySide ? null : (
        <SdkButton
          type="button"
          onClick={onBack}
          className={cx(
            '-mt-2 mb-1 -ml-1 flex min-h-11 w-fit items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
            !panes && 'md:hidden',
          )}
        >
          <ChevronLeft className="size-4" strokeWidth={1.75} /> {backLabel}
        </SdkButton>
      )}
      {/* The controls stay beside the name; the name wraps first. They move
          under it only when not even 8rem are left (large text). Phones set
          the name one step smaller so most names keep to one line. */}
      <div className="flex flex-wrap items-start gap-x-3 gap-y-2 @max-md:[--text-title-page--line-height:1.5rem] @max-md:[--text-title-page:1.125rem] @2xl:gap-x-6">
        <div className="flex min-w-0 flex-1 basis-32 flex-wrap items-center gap-x-3">
          <div className="flex min-h-11 min-w-0 items-center gap-2.5 lg:min-h-8">
            {logo ? (
              <span className="flex shrink-0 items-center text-text-muted">
                {logo}
              </span>
            ) : null}
            <h2
              ref={titleRef}
              id={titleId}
              tabIndex={-1}
              data-detail-title={id}
              className="min-w-0 rounded-xs text-title-page text-text wrap-anywhere outline-none focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              {title}
            </h2>
          </div>
          {kind ? (
            <span className="text-body text-text-faint">{kind}</span>
          ) : null}
          {badge}
          {status}
        </div>
        {actions ? (
          <div className="flex min-h-11 flex-wrap items-center gap-2 @max-2xl:order-last @max-2xl:basis-full lg:min-h-8">
            {actions}
          </div>
        ) : null}
        <div className="flex min-h-11 shrink-0 items-center gap-2 lg:min-h-8">
          {pendingLabel ? (
            <span
              role="status"
              aria-live="polite"
              data-testid="detail-enabled-pending"
              className="inline-flex items-center gap-1.5 text-body-sm text-text-muted"
            >
              <Spinner className="size-3 text-text-muted" />
              <span className="@max-2xl:sr-only">{pendingLabel}</span>
            </span>
          ) : null}
          {enabled !== undefined ? (
            <ToggleSwitch
              variant="compact"
              role="switch"
              aria-label={switchLabel}
              checked={enabled}
              disabled={enabledDisabled}
              loading={enabledLoading}
              onChange={(event) => onEnabledChange?.(event.target.checked)}
            />
          ) : null}
          {menu ??
            (onDelete ? (
              <Button
                variant="danger"
                iconLeft={<Trash2 />}
                loading={deleting}
                disabled={deleteDisabled}
                onClick={onDelete}
              >
                Delete
              </Button>
            ) : null)}
        </div>
      </div>
      {statusSentence ? (
        <div className="mt-1.5 text-body text-text-muted">{statusSentence}</div>
      ) : null}
      {menu == null || facts.length > 0 ? (
        <p className="mt-1.5 flex min-h-5 min-w-0 flex-wrap items-center gap-x-1.5 text-body-sm text-text-faint">
          {facts.map((fact, index) => (
            <span key={index} className="inline-flex min-w-0 items-center">
              {fact}
              {menu == null || index < facts.length - 1 ? (
                <span aria-hidden="true" className="ml-1.5">
                  ·
                </span>
              ) : null}
            </span>
          ))}
          {menu == null ? (
            <span className="inline-flex min-w-0 items-center gap-0.5">
              <span className="break-all font-mono text-data">{id}</span>
              <IconButton
                label={`Copy ${idLabel.toLowerCase()}`}
                className="-my-3 lg:-my-1.5 lg:h-7 lg:w-7"
                onClick={() => void copy(id, idLabel)}
              >
                {copied ? (
                  <Check strokeWidth={1.75} />
                ) : (
                  <Copy strokeWidth={1.75} />
                )}
              </IconButton>
            </span>
          ) : null}
        </p>
      ) : null}
    </header>
  );
}

/** Loading placeholder with the `DetailHeader` geometry. */
export function DetailHeaderSkeleton() {
  return (
    <header
      data-detail-header=""
      className={cx('shrink-0 pt-4 pb-5 md:pt-6', PANE_INSET_CLASS)}
    >
      <div className="flex min-h-11 flex-wrap items-center justify-between gap-x-6 gap-y-2 lg:min-h-8">
        <div className="flex max-w-full min-w-0 items-center gap-3">
          <Skeleton className="h-7 w-48" />
          <Skeleton className="h-5 w-20" />
        </div>
        <div className="flex items-center gap-3">
          <Skeleton className="h-5 w-16" />
          <Skeleton className="h-8 w-20" />
        </div>
      </div>
      <div className="mt-1.5 flex min-h-5 items-center">
        <Skeleton className="h-4 w-72 max-w-full" />
      </div>
    </header>
  );
}

/**
 * Lays `DetailSection`s out in reading order: one column, then two equal
 * columns once the pane body (`@container/detail`) is 56rem wide. Sections in
 * one row share the row's top; `span="full"` sections
 * take the whole row.
 */
export function DetailSectionGrid({ children }: { children: ReactNode }) {
  return (
    <div
      data-detail-section-grid=""
      className="grid min-w-0 grid-cols-1 items-start gap-y-10 @[56rem]/detail:grid-cols-2 @[56rem]/detail:gap-x-12"
    >
      {children}
    </div>
  );
}

/**
 * One titled region of a detail pane, set apart by space: a
 * `text-title-section` h3 with a faint context line on the same baseline and an
 * optional action, then the content. `collapsible` sections are a disclosure, closed
 * unless `defaultOpen`. Each section is its own size container, so rows and
 * fact grids inside respond to the section's width, not the pane's.
 */
export function DetailSection({
  title,
  titleAddon,
  description,
  action,
  headerAction,
  children,
  className,
  titleId,
  span,
  collapsible = false,
  defaultOpen = false,
  ...rest
}: {
  title: ReactNode;
  /** Inline accessory shown beside the heading without entering the h3 name. */
  titleAddon?: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  /** Utility controls kept beside a collapsible summary without toggling <details>. */
  headerAction?: ReactNode;
  children: ReactNode;
  className?: string;
  titleId?: string;
  /** In a `DetailSectionGrid`, span both columns. */
  span?: 'full';
  collapsible?: boolean;
  defaultOpen?: boolean;
} & Omit<HTMLAttributes<HTMLElement>, 'title' | 'children'>) {
  const generatedId = useId();
  const headingId = titleId ?? generatedId;
  const hasChildren =
    children != null && children !== false && children !== true;
  const sectionClass = cx(
    '@container flex min-w-0 flex-col',
    span === 'full' && '@[56rem]/detail:col-span-2',
    className,
  );
  const heading = (
    <div className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5">
      <div className="flex items-center gap-1.5">
        <h3 id={headingId} className="text-title-section text-text">
          {title}
        </h3>
        {titleAddon}
      </div>
      {description ? (
        <div
          className="min-w-0 text-body text-text-faint"
          data-slot="section-subtitle"
        >
          {description}
        </div>
      ) : null}
    </div>
  );

  if (collapsible) {
    return (
      <section
        aria-labelledby={headingId}
        data-detail-section=""
        className={sectionClass}
        {...rest}
      >
        <div className={headerAction ? 'relative' : undefined}>
          <details open={defaultOpen || undefined} className="group/detail">
            <summary
              className={cx(
                'group/summary -mx-1 flex cursor-pointer list-none justify-between gap-4 rounded-sm px-1 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 [&::-webkit-details-marker]:hidden',
                'min-h-11 items-center lg:min-h-8',
                Boolean(headerAction) && 'mr-12 lg:mr-10',
              )}
            >
              {heading}
              <span
                aria-hidden="true"
                className="inline-flex min-h-7 shrink-0 items-center gap-1 text-body-sm text-text-muted transition-colors group-hover/summary:text-text"
              >
                <span className="group-open/detail:hidden">Show</span>
                <span className="hidden group-open/detail:inline">Hide</span>
                <ChevronRight
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className="size-3 shrink-0 transition-transform duration-150 group-open/detail:rotate-90 motion-reduce:transition-none"
                />
              </span>
            </summary>
            {hasChildren || action ? (
              <div className="mt-3 flex flex-col gap-3">
                {action ? (
                  <div className="flex justify-end">{action}</div>
                ) : null}
                {children}
              </div>
            ) : null}
          </details>
          {headerAction ? (
            <div className="absolute right-0 top-0 flex min-h-11 lg:min-h-8 items-center gap-1.5">
              {headerAction}
            </div>
          ) : null}
        </div>
      </section>
    );
  }

  return (
    <section
      aria-labelledby={headingId}
      data-detail-section=""
      className={cx(sectionClass, hasChildren && 'gap-3')}
      {...rest}
    >
      {/* The action shares the heading's line while both fit the section
          and wraps under it otherwise, so a half-width section never
          overflows. */}
      <header className="flex min-h-8 flex-wrap items-center justify-between gap-x-4 gap-y-2">
        {heading}
        {action ? (
          <div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-2">
            {action}
          </div>
        ) : null}
      </header>
      {children}
    </section>
  );
}

/** Label / value / action rows with `border-row` dividers. */
export function DetailRows({
  children,
  className,
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cx(
        'flex flex-col divide-y divide-border-row border-y border-border-row',
        className,
      )}
      {...rest}
    >
      {children}
    </div>
  );
}

export function DetailRow({
  label,
  description,
  children,
  action,
  className,
  ...rest
}: {
  label: ReactNode;
  description?: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
} & Omit<HTMLAttributes<HTMLDivElement>, 'children'>) {
  return (
    <div
      className={cx(
        'grid min-w-0 gap-x-6 gap-y-1.5 py-3 @lg:grid-cols-[minmax(0,12rem)_minmax(0,1fr)_auto] @lg:items-baseline',
        className,
      )}
      {...rest}
    >
      <div className="min-w-0">
        <div className="text-label text-text-faint">{label}</div>
        {description ? (
          <div className="mt-0.5 text-caption text-text-muted">
            {description}
          </div>
        ) : null}
      </div>
      <div className="min-w-0 break-words text-body text-text">{children}</div>
      {action ? (
        <div className="flex items-center gap-2 @lg:justify-end">{action}</div>
      ) : null}
    </div>
  );
}

/**
 * A 2-4 column grid of small related facts. Its second column starts where the
 * values of the setting rows below it start.
 */
export function DetailFacts({
  children,
  className,
  ...rest
}: HTMLAttributes<HTMLDListElement>) {
  return (
    <dl
      className={cx(
        'grid grid-cols-2 gap-x-4 gap-y-4 @xl:grid-cols-[minmax(0,15rem)_minmax(0,1fr)] @2xl:grid-cols-[minmax(0,15rem)_repeat(2,minmax(0,1fr))] @4xl:grid-cols-[minmax(0,15rem)_repeat(3,minmax(0,1fr))]',
        className,
      )}
      {...rest}
    >
      {children}
    </dl>
  );
}

export function DetailFact({
  label,
  children,
  hint,
}: {
  label: ReactNode;
  children: ReactNode;
  /** Faint caption under the value. */
  hint?: ReactNode;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <dt className="text-label text-text-faint">{label}</dt>
      <dd className="min-w-0 break-words text-body text-text">
        {children}
        {hint ? (
          <span className="mt-0.5 block text-caption text-text-faint">
            {hint}
          </span>
        ) : null}
      </dd>
    </div>
  );
}
