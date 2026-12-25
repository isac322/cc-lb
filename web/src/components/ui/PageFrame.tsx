import { Link } from '@tanstack/react-router';
import { ArrowUpRight } from 'lucide-react';
import {
  createContext,
  type ReactNode,
  type RefCallback,
  useCallback,
  useMemo,
  useState,
} from 'react';
import { cx, PageHeader } from './primitives';
import {
  TAB_TRAILING_LINK_CLASS,
  type TabItem,
  Tabs,
  tabPanelProps,
} from './Tabs';

export interface FrameTrailingLink {
  to: string;
  search?: Record<string, unknown>;
  /** Visible label on desktop (`sm+`), and everywhere if `mobileLabel` is omitted. */
  label: string;
  /** Optional shorter label below `sm` (e.g. `Connect` for `User onboarding in Connect`). */
  mobileLabel?: string;
}

export interface FrameTabsConfig<T extends string> {
  ariaLabel: string;
  idPrefix: string;
  items: readonly TabItem<T>[];
  value: T;
  onChange: (next: T) => void;
  /** Single cross-route router link rendered at the right end of the tab bar. */
  trailingLink?: FrameTrailingLink;
}

/** `wide` holds at most 1440px of content, `narrow` 860px for one task. */
export type FrameWidth = 'wide' | 'narrow';

type DocumentFrameBaseProps = {
  /** Names the page in the shell's h1; nothing repeats it in the page. */
  title: ReactNode;
  /** One line under the top bar that says what the page is for. */
  subtitle?: ReactNode;
  /** Same as `subtitle`. */
  description?: ReactNode;
  /** Beside the tabs when there are tabs, else beside the subtitle. */
  actions?: ReactNode;
  width?: FrameWidth;
  children: ReactNode;
  'data-testid'?: string;
};

export type DocumentFrameProps<T extends string = string> =
  DocumentFrameBaseProps &
    (
      | {
          /** Page-level places, first in the page. */
          tabs: FrameTabsConfig<T>;
          back?: never;
        }
      | {
          /** Back-navigation control on its own row above the subtitle. */
          back: ReactNode;
          tabs?: never;
        }
      | {
          tabs?: never;
          back?: never;
        }
    );

/**
 * Every page sits in the same frame: `page-frame` (shell.css) sets its measure,
 * its centring and its padding, and the shell puts the title on its left edge.
 * `narrow` keeps the left edge and holds a single task on a shorter line.
 */
const FRAME_CLASS = 'page-frame px-[var(--page-pad)]';

/**
 * Closed page frame for document and tabbed routes. The shell owns the title,
 * so the page starts with its subtitle, tabs or first section. Sections are
 * 40px apart.
 */
export function DocumentFrame<T extends string = string>(
  props: DocumentFrameProps<T>,
) {
  const {
    title,
    subtitle = props.description,
    actions,
    width = 'wide',
    children,
    tabs,
    back,
    'data-testid': testId,
  } = props;
  const link = tabs?.trailingLink;
  const trailing =
    link || (tabs && actions) ? (
      <div className="flex max-w-full flex-wrap items-center gap-x-4 gap-y-2">
        {link ? (
          <Link
            to={link.to as never}
            search={link.search as never}
            className={TAB_TRAILING_LINK_CLASS}
          >
            {link.mobileLabel ? (
              <>
                <span className="max-sm:hidden">{link.label}</span>
                <span className="sm:hidden">{link.mobileLabel}</span>
              </>
            ) : (
              <span>{link.label}</span>
            )}
            <ArrowUpRight className="size-4" aria-hidden="true" />
          </Link>
        ) : null}
        {actions}
      </div>
    ) : undefined;

  return (
    <div
      data-frame="document"
      data-width={width}
      data-scroll-policy="page"
      data-testid={testId}
      className={cx(
        'flex flex-col gap-5 pt-4 pb-10 md:pt-6 lg:pt-7 lg:pb-14',
        FRAME_CLASS,
      )}
    >
      {back}
      <PageHeader
        title={title}
        description={subtitle}
        actions={tabs ? undefined : actions}
      />
      {tabs ? (
        <>
          <div className="shrink-0" data-slot="page-tabs">
            <Tabs
              ariaLabel={tabs.ariaLabel}
              idPrefix={tabs.idPrefix}
              value={tabs.value}
              onChange={tabs.onChange}
              items={tabs.items}
              trailing={trailing}
              rule={false}
            />
          </div>
          <div
            {...tabPanelProps(tabs.idPrefix, tabs.value)}
            className="min-w-0 space-y-10 rounded-xs"
          >
            {children}
          </div>
        </>
      ) : (
        <div className="min-w-0 space-y-10">{children}</div>
      )}
    </div>
  );
}

/**
 * The rows of a console page, as a direct child of the `fill` inspector. The
 * 12px side room holds the mark of the open row.
 */
export const CONSOLE_PANE_CLASS =
  '-mx-3 min-w-0 px-3 tall:min-h-0 tall:flex-1 tall:overflow-y-auto tall:[--shell-bottom:0px] tall:[--shell-top:0px]';

/**
 * Closed page frame for a stream (`/logs`, `/audit`): 12px between toolbar and
 * feed. In a tall window it fills the screen and only `CONSOLE_PANE_CLASS`
 * scrolls; in a low one the page does.
 */
export function ConsoleFrame({
  title,
  subtitle,
  actions,
  children,
  'data-testid': testId,
}: {
  title: string;
  subtitle?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  'data-testid'?: string;
}) {
  return (
    <div
      data-frame="console"
      data-scroll-policy="panes-when-tall"
      data-testid={testId}
      className={cx(
        'flex min-h-0 flex-col gap-3 pt-4 pb-4 tall:h-shell md:pt-6 lg:pt-7',
        FRAME_CLASS,
      )}
    >
      <PageHeader title={title} description={subtitle} actions={actions} />
      {children}
    </div>
  );
}

// ─── List + detail ───────────────────────────────────────────────────────────
/** The list keeps 348px and sits beside the detail only if that keeps 560px. */
const SPLIT_MIN_WIDTH = 348 + 560;

export interface SplitLayout {
  /** Passed on to `SplitFrame`, which measures itself with it. */
  frameRef: RefCallback<HTMLElement>;
  /** True: list and detail side by side. False: one at a time. */
  sideBySide: boolean;
}

/**
 * Whether list and detail fit side by side, measured on the space the frame
 * really has (a collapsed rail counts). Use `sideBySide` for decisions such as
 * opening the first row on arrival, and pass the result to `SplitFrame`.
 */
export function useSplitLayout(): SplitLayout {
  const [sideBySide, setSideBySide] = useState(
    () =>
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(min-width: 72rem)').matches,
  );
  const frameRef = useCallback((frame: HTMLElement | null) => {
    if (!frame || typeof ResizeObserver === 'undefined') return;
    const measure = () => {
      // No width yet means no layout (hidden or not attached): keep the guess.
      if (frame.clientWidth > 0) {
        setSideBySide(frame.clientWidth >= SPLIT_MIN_WIDTH);
      }
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);
  return useMemo(() => ({ frameRef, sideBySide }), [frameRef, sideBySide]);
}

/**
 * How the surrounding `SplitFrame` arranges its panes; `null` where the page
 * arranges them itself.
 */
export const SplitPaneContext = createContext<{
  sideBySide: boolean;
  detailOpen: boolean;
} | null>(null);

/**
 * Closed page frame for list + detail routes; `EntityList` and `DetailPane`
 * own their padding, 24px from `md`, so 4px more meets the frame's left edge. With `layout` (from `useSplitLayout`) the
 * panes show side by side when they fit, otherwise the list, or the detail
 * with its back link once `detailOpen`.
 */
export function SplitFrame({
  layout,
  detailOpen = false,
  children,
  'data-testid': testId,
}: {
  layout?: SplitLayout;
  detailOpen?: boolean;
  children: ReactNode;
  'data-testid'?: string;
}) {
  const sideBySide = layout?.sideBySide;
  const panes = useMemo(
    () => (sideBySide === undefined ? null : { sideBySide, detailOpen }),
    [sideBySide, detailOpen],
  );
  return (
    <div
      ref={layout?.frameRef}
      data-frame="split"
      data-scroll-policy="panes-always"
      data-testid={testId}
      className="page-frame flex h-shell min-h-0 lg:pl-1"
    >
      <SplitPaneContext.Provider value={panes}>
        {children}
      </SplitPaneContext.Provider>
    </div>
  );
}
