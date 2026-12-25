import { ChevronDown, ChevronRight, ChevronUp, X } from 'lucide-react';
import {
  Component,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { LoadFailure } from '../ui/LoadFailure';
import { PermissionState } from '../ui/PermissionState';
import { cx, Drawer, EmptyState, IconButton, Skeleton } from '../ui/primitives';
import { scrollParentOf } from './scrollParent';
import { useElementWidth } from './useElementWidth';

const PANEL_WIDTH = 400;
const GAP = 28;
const INTERACTIVE =
  'a, button:not([data-step]), input, textarea, select, summary, [role=slider], [tabindex="0"]';

const HOLD_MS = 500;

interface KeptPlace {
  element: Element;
  top: number;
}

/**
 * Keeps the reader's place when the panel docks or leaves: the feed gets
 * another width, its rows another height, and the row they acted on would
 * otherwise slide away. A class, because only `getSnapshotBeforeUpdate` can
 * read the old layout.
 */
class KeepPlace extends Component<{
  docked: boolean;
  /** The row of the open item. */
  row: () => HTMLElement | null | undefined;
  main: () => HTMLElement | null;
}> {
  private stop: (() => void) | null = null;

  getSnapshotBeforeUpdate(previous: { docked: boolean }): KeptPlace | null {
    if (previous.docked === this.props.docked) return null;
    const main = this.props.main();
    if (!main) return null;
    let element: Element | null | undefined = this.props.row();
    const rect = element?.getBoundingClientRect();
    if (!rect || rect.bottom <= 0 || rect.top >= window.innerHeight) {
      // Scrolled away from it since: keep what is on screen instead.
      element = document
        .elementFromPoint?.(
          main.getBoundingClientRect().left + 40,
          window.innerHeight / 2,
        )
        ?.closest('tr, li');
    }
    if (!element || !main.contains(element)) return null;
    return { element, top: element.getBoundingClientRect().top };
  }

  componentDidUpdate(
    _props: unknown,
    _state: unknown,
    place: KeptPlace | null,
  ) {
    if (!place) return;
    this.stop?.();
    const main = this.props.main();
    if (!main) return;
    const { element, top } = place;
    const restore = () => {
      if (!element.isConnected) return;
      const moved = element.getBoundingClientRect().top - top;
      if (Math.abs(moved) >= 1) {
        scrollParentOf(element).scrollTop += moved;
      }
    };
    restore();
    if (typeof ResizeObserver === 'undefined') return;
    // Rows measure their new width and settle over the next frames.
    const observer = new ResizeObserver(restore);
    observer.observe(main);
    const userInput = ['wheel', 'touchmove', 'keydown', 'pointerdown'] as const;
    const stop = () => {
      observer.disconnect();
      clearTimeout(timer);
      for (const type of userInput) window.removeEventListener(type, onInput);
      this.stop = null;
    };
    const started = performance.now();
    // The key press that closed the panel still has to reach the window.
    const onInput = (event: Event) => {
      if (event.timeStamp > started) stop();
    };
    const timer = setTimeout(stop, HOLD_MS);
    for (const type of userInput) {
      window.addEventListener(type, onInput, { passive: true });
    }
    this.stop = stop;
  }

  componentWillUnmount() {
    this.stop?.();
  }

  render() {
    return null;
  }
}

/**
 * Lays out a feed with the inspector of its selected row: beside the feed
 * while the feed keeps `minMain` pixels, otherwise in a drawer over it.
 *
 * Opening moves focus to the title, as does choosing another item while it is
 * docked. Closing returns it to the opener (or `returnFocus`). Escape closes the
 * panel from anywhere in feed or panel; Up and Down on the panel call `onStep`.
 */
export function Inspector({
  open,
  onClose,
  itemId,
  title,
  meta,
  content,
  onStep,
  returnFocus,
  minMain = 640,
  ariaLabel,
  children,
  fill = false,
}: {
  open: boolean;
  onClose: () => void;
  /** Tells one item from the next. */
  itemId: string | null;
  title: ReactNode;
  /** Faint text beside the title, e.g. the HTTP status. */
  meta?: ReactNode;
  content: ReactNode;
  onStep?: (direction: 1 | -1) => void;
  /** Where focus goes on close when the opener is gone. */
  returnFocus?: () => HTMLElement | null | undefined;
  minMain?: number;
  /** Names the docked panel, e.g. "Request details". */
  ariaLabel: string;
  /** The feed; a function learns whether the panel is docked beside it. */
  children: ReactNode | ((docked: boolean) => ReactNode);
  /**
   * On a console page: takes the rest of a roomy screen, where the feed and the
   * panel scroll on their own. The feed brings a `ConsolePane`.
   */
  fill?: boolean;
}) {
  const [frameRef, width] = useElementWidth<HTMLDivElement>();
  const mainRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const returnFocusRef = useRef(returnFocus);
  useLayoutEffect(() => {
    returnFocusRef.current = returnFocus;
  });
  const fits = width >= minMain + GAP + PANEL_WIDTH;
  const docked = open && fits;

  useEffect(() => {
    if (!docked) return;
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement ? active : null;
    titleRef.current?.focus({ preventScroll: true });
    const heading = titleRef.current;
    return () => {
      // Leave focus alone when the user has already moved it elsewhere.
      const panel = heading?.closest('aside');
      const current = document.activeElement;
      if (current && current !== document.body && !panel?.contains(current)) {
        return;
      }
      const target =
        returnFocusRef.current?.() ??
        (opener.current?.isConnected ? opener.current : null);
      target?.focus({ preventScroll: true });
    };
  }, [docked]);
  // Another row was opened beside the panel: go to it, as on the first one.
  // Steps and links from inside the panel keep focus where it is.
  const shownId = useRef(itemId);
  useEffect(() => {
    const changed = shownId.current !== itemId;
    shownId.current = itemId;
    if (!docked || !changed) return;
    const active = document.activeElement;
    if (active instanceof HTMLElement && mainRef.current?.contains(active)) {
      opener.current = active;
    } else if (active && active !== document.body) {
      return;
    }
    titleRef.current?.focus({ preventScroll: true });
  }, [docked, itemId]);

  const onEscape = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== 'Escape' || event.defaultPrevented || !docked) return;
    // React also hands on key presses from popups and dialogs opened here.
    if (!event.currentTarget.contains(event.target as Node)) return;
    event.preventDefault();
    onClose();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.defaultPrevented) return;
    if (!onStep || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) {
      return;
    }
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) {
      return;
    }
    // A control around the panel (a focusable tab panel) does not count.
    const control = (event.target as HTMLElement).closest(INTERACTIVE);
    if (control && !control.contains(event.currentTarget)) return;
    event.preventDefault();
    onStep(event.key === 'ArrowDown' ? 1 : -1);
  };

  return (
    <div
      ref={frameRef}
      onKeyDown={onEscape}
      className={cx(
        'min-w-0',
        fill && 'in-data-panes:min-h-0 in-data-panes:flex-1',
      )}
    >
      <KeepPlace
        docked={docked}
        main={() => mainRef.current}
        row={() => {
          const row = returnFocus?.();
          if (row) return row;
          const active = document.activeElement;
          return active instanceof HTMLElement &&
            mainRef.current?.contains(active)
            ? active
            : null;
        }}
      />
      <div
        className={cx(
          docked && 'grid items-start',
          fill && 'in-data-panes:h-full',
          fill && docked && 'in-data-panes:grid-rows-[minmax(0,1fr)]',
        )}
        style={
          docked
            ? {
                gridTemplateColumns: `minmax(0,1fr) ${PANEL_WIDTH}px`,
                columnGap: GAP,
              }
            : undefined
        }
      >
        <div
          ref={mainRef}
          className={cx(
            'min-w-0',
            fill &&
              'in-data-panes:flex in-data-panes:h-full in-data-panes:min-h-0 in-data-panes:flex-col',
          )}
        >
          {typeof children === 'function' ? children(docked) : children}
        </div>
        {docked ? (
          <aside
            aria-label={ariaLabel}
            onKeyDown={onKeyDown}
            className={cx(
              'sticky top-[calc(var(--shell-top)+1rem)] max-h-[calc(100dvh-var(--shell-chrome)-2rem)] surface-raise overflow-y-auto rounded-md px-5 py-4',
              fill && 'in-data-panes:static in-data-panes:max-h-full',
            )}
          >
            <header className="flex items-start justify-between gap-3">
              <div className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5 pt-1">
                <h2
                  ref={titleRef}
                  tabIndex={-1}
                  className="rounded-sm text-title-section text-text [overflow-wrap:anywhere] focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                >
                  {title}
                </h2>
                {meta != null ? (
                  <span className="text-body text-text-faint">{meta}</span>
                ) : null}
              </div>
              <IconButton
                label={`Close ${ariaLabel.toLowerCase()}`}
                className="-mr-2"
                onClick={onClose}
              >
                <X aria-hidden="true" strokeWidth={1.75} />
              </IconButton>
            </header>
            <div className="mt-2">{content}</div>
          </aside>
        ) : null}
      </div>
      {/* The drawer renders elsewhere in the page, but its key presses still
          reach this wrapper, also from its title, where focus starts. */}
      <div className="contents" onKeyDown={onKeyDown}>
        <Drawer
          open={open && width > 0 && !fits}
          onOpenChange={(next) => {
            if (!next) onClose();
          }}
          width="md"
          title={
            <span className="flex flex-wrap items-baseline gap-x-3 [overflow-wrap:anywhere]">
              {title}
              {meta != null ? (
                <span className="text-body font-normal text-text-faint">
                  {meta}
                </span>
              ) : null}
            </span>
          }
          finalFocus={
            returnFocus ? () => returnFocusRef.current?.() ?? true : undefined
          }
        >
          <div className="px-4 py-4">{content}</div>
        </Drawer>
      </div>
    </div>
  );
}

/** Moves to the item above or below in the list the detail belongs to. */
export function InspectorSteps({
  noun,
  onStep,
  canStep,
}: {
  /** What the list holds, e.g. "request". */
  noun: string;
  onStep: (direction: 1 | -1) => void;
  canStep: { previous: boolean; next: boolean };
}) {
  const steps = [
    ['Previous', 'Up', -1, canStep.previous, ChevronUp],
    ['Next', 'Down', 1, canStep.next, ChevronDown],
  ] as const;
  return (
    <span className="ml-auto flex">
      {steps.map(([word, key, direction, possible, Icon]) => (
        <IconButton
          key={word}
          label={`${word} ${noun} (${key})`}
          data-step=""
          // Stays focusable, so the arrow keys go on at the end of the list.
          aria-disabled={!possible || undefined}
          className={possible ? undefined : 'control-disabled'}
          onClick={possible ? () => onStep(direction) : undefined}
        >
          <Icon aria-hidden="true" strokeWidth={1.75} />
        </IconButton>
      ))}
    </span>
  );
}

/** A collapsible part of an inspector; the closed line shows its value. */
export function InspectorGroup({
  title,
  summary,
  children,
  defaultOpen = false,
}: {
  title: string;
  /** One line with the current value, shown while closed. */
  summary?: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const id = useId();
  return (
    <section className="border-b border-subtle">
      <h3 className="m-0">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={open ? id : undefined}
          onClick={() => setOpen((shown) => !shown)}
          className="flex min-h-11 w-full items-center gap-3 rounded-sm py-2.5 text-left text-body text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
        >
          {/* Large text moves the summary under the title. */}
          <span className="flex min-w-0 flex-1 flex-wrap gap-x-3">
            <span className="min-w-0 font-medium [overflow-wrap:anywhere]">
              {title}
            </span>
            {open || summary == null ? null : (
              <span className="min-w-0 flex-1 basis-32 text-right text-text-faint [overflow-wrap:anywhere]">
                {summary}
              </span>
            )}
          </span>
          <ChevronRight
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'size-4 shrink-0 text-text-muted transition-transform motion-reduce:transition-none',
              open && 'rotate-90',
            )}
          />
        </button>
      </h3>
      {open ? (
        <div id={id} className="pb-4">
          {children}
        </div>
      ) : null}
    </section>
  );
}

export type LookupState = 'loading' | 'missing' | 'denied' | 'failed';

/** Stands in for an item opened by its ID while there is nothing to show. */
export function InspectorLookup({
  noun,
  id,
  state,
  error,
  onRetry,
}: {
  /** What the ID names, e.g. "request". */
  noun: string;
  id: string;
  state: LookupState;
  /** What a failed read answered. */
  error?: unknown;
  onRetry?: () => void;
}) {
  if (state === 'failed') {
    return (
      <LoadFailure
        className="mt-3"
        what={`this ${noun}`}
        error={error}
        onRetry={() => onRetry?.()}
      />
    );
  }
  if (state === 'denied') return <PermissionState headingLevel={3} />;
  if (state === 'missing') {
    return (
      <EmptyState
        title={`No ${noun} with this ID`}
        description={
          <>
            <span className="font-mono text-data [overflow-wrap:anywhere]">
              {id}
            </span>{' '}
            is not recorded. Check the ID; old ones are removed after the
            retention period.
          </>
        }
      />
    );
  }
  return (
    <div
      role="status"
      aria-label={`Loading ${noun}`}
      className="space-y-3 py-2"
    >
      <Skeleton className="h-5 w-4/5" />
      <Skeleton className="h-5 w-3/5" />
      <Skeleton className="mt-6 h-40 w-full" />
    </div>
  );
}
