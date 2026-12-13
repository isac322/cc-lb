import { Link } from '@tanstack/react-router';
import { ArrowUpRight } from 'lucide-react';
import type { ReactNode } from 'react';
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

type DocumentFrameBaseProps = {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  'data-testid'?: string;
};

export type DocumentFrameProps<T extends string = string> =
  DocumentFrameBaseProps &
    (
      | {
          /** Page-level tab bar rendered at the canonical top baseline (FR4/T1). */
          tabs: FrameTabsConfig<T>;
          /**
           * Locks the desktop (`lg+`) frame to `h-shell` (with `min-h-[36rem]`
           * short-window safety) so inner panes scroll independently while
           * keeping the exact same top inset and tab bar baseline (S1/T4).
           */
          fit?: boolean;
          back?: never;
        }
      | {
          /** Back-navigation control rendered above a sub-route detail title (H3). */
          back: ReactNode;
          tabs?: never;
          fit?: never;
        }
      | {
          tabs?: never;
          fit?: never;
          back?: never;
        }
    );

/**
 * Closed page frame for document and tabbed-workspace routes
 * (`/`, `/providers/$provider`, `/connect`, `/settings`, `/plugins`, `/federation`).
 *
 * Owns page width (`90rem`), horizontal gutters (`16/32/40px`), top inset
 * (`20/32/40px`), bottom inset, and the 32px tab-bar/header-to-body rhythm
 * (Invariants FR1–FR4, H1–H3, T1–T5, L1–L2, S1).
 */
export function DocumentFrame<T extends string = string>(
  props: DocumentFrameProps<T>,
) {
  const {
    title,
    description,
    actions,
    children,
    'data-testid': testId,
  } = props;

  if (props.tabs) {
    const { tabs } = props;
    const isViewportFit = Boolean(props.fit);
    const trailingNode = tabs.trailingLink ? (
      <Link
        to={tabs.trailingLink.to as never}
        search={tabs.trailingLink.search as never}
        className={TAB_TRAILING_LINK_CLASS}
      >
        {tabs.trailingLink.mobileLabel ? (
          <>
            <span className="max-sm:hidden">{tabs.trailingLink.label}</span>
            <span className="sm:hidden">{tabs.trailingLink.mobileLabel}</span>
          </>
        ) : (
          <span>{tabs.trailingLink.label}</span>
        )}
        <ArrowUpRight className="size-3.5" aria-hidden="true" />
      </Link>
    ) : undefined;

    return (
      <div
        data-frame="document"
        data-scroll-policy={isViewportFit ? 'panes-from-lg' : 'page'}
        data-testid={testId}
        className={cx(
          'flex flex-col w-full max-w-[90rem] mx-auto px-4 pt-5 md:px-8 md:pt-8 lg:px-10 lg:pt-10',
          isViewportFit
            ? 'pb-10 lg:h-shell lg:min-h-[36rem] lg:overflow-hidden lg:pb-6'
            : 'pb-10 lg:pb-16',
        )}
      >
        <PageHeader title={title} description={description} actions={actions} />
        <div className="shrink-0 mb-8" data-slot="page-tabs">
          <Tabs
            ariaLabel={tabs.ariaLabel}
            idPrefix={tabs.idPrefix}
            value={tabs.value}
            onChange={tabs.onChange}
            items={tabs.items}
            trailing={trailingNode}
          />
        </div>
        <div
          {...tabPanelProps(tabs.idPrefix, tabs.value)}
          className={cx(
            'min-w-0',
            isViewportFit && 'flex flex-col lg:flex-1 lg:min-h-0',
          )}
        >
          {children}
        </div>
      </div>
    );
  }

  if (props.back) {
    return (
      <div
        data-frame="document"
        data-scroll-policy="page"
        data-testid={testId}
        className="w-full max-w-[90rem] mx-auto px-4 pt-5 pb-10 md:px-8 md:pt-8 lg:px-10 lg:pt-10 lg:pb-16"
      >
        <div className="space-y-1 [&_header]:mb-0">
          {props.back}
          <PageHeader
            title={title}
            description={description}
            actions={actions}
          />
        </div>
        <div className="mt-8 space-y-12 lg:space-y-16">{children}</div>
      </div>
    );
  }

  return (
    <div
      data-frame="document"
      data-scroll-policy="page"
      data-testid={testId}
      className="w-full max-w-[90rem] mx-auto px-4 pt-5 pb-10 md:px-8 md:pt-8 lg:px-10 lg:pt-10 lg:pb-16 space-y-12 lg:space-y-16"
    >
      <PageHeader title={title} description={description} actions={actions} />
      {children}
    </div>
  );
}

/**
 * Closed page frame for full-viewport data-stream consoles (`/logs`, `/audit`).
 * Owns the `90rem` measure, `16/32/40px` gutters, compact `16/24px` top inset,
 * `12px` toolbar gap, and `md:h-shell` viewport height lock (FR1–FR4, S1).
 */
export function ConsoleFrame({
  title,
  children,
  'data-testid': testId,
}: {
  title: string;
  children: ReactNode;
  'data-testid'?: string;
}) {
  return (
    <div
      data-frame="console"
      data-scroll-policy="panes-from-md"
      data-testid={testId}
      className="flex flex-col gap-3 md:h-shell min-h-0 w-full max-w-[90rem] mx-auto px-4 md:px-8 lg:px-10 pt-4 md:pt-6 pb-4"
    >
      <PageHeader title={title} />
      {children}
    </div>
  );
}

/**
 * Closed page frame for edge-to-edge Master-Detail split routes (`/upstreams`,
 * `/principals`). Delegates horizontal gutters to `EntityList` and `DetailPane`
 * (FR1–FR4, S1).
 */
export function SplitFrame({
  children,
  'data-testid': testId,
}: {
  children: ReactNode;
  'data-testid'?: string;
}) {
  return (
    <div
      data-frame="split"
      data-scroll-policy="panes-always"
      data-testid={testId}
      className="h-shell min-h-0 flex w-full max-w-[90rem] mx-auto"
    >
      {children}
    </div>
  );
}
