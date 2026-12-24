import { type HTMLAttributes, type ReactNode, useId } from 'react';
import { cx } from '../ui/primitives';

/** Rows of what is set up beside the connection, in one ruled group. */
export function SetupRows({ children }: { children: ReactNode }) {
  return (
    <div className="flex flex-col border-t border-subtle empty:hidden">
      {children}
    </div>
  );
}

/** One such thing: its name and state, what it holds, and its actions. */
export function SetupRow({
  title,
  titleAddon,
  action,
  children,
  className,
  ...rest
}: {
  title: string;
  titleAddon?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
} & Omit<HTMLAttributes<HTMLElement>, 'title' | 'children'>) {
  const headingId = useId();
  return (
    <section
      aria-labelledby={headingId}
      {...rest}
      tabIndex={-1}
      className={cx(
        '@container scroll-mt-16 border-b border-subtle outline-none',
        className,
      )}
    >
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-4 gap-y-1 py-3 @3xl:grid-cols-[minmax(0,15rem)_minmax(0,1fr)_auto]">
        <div className="flex min-h-11 min-w-0 flex-wrap items-center gap-x-2.5 gap-y-0.5 lg:min-h-8">
          <h3 id={headingId} className="text-title-section text-text">
            {title}
          </h3>
          {titleAddon}
        </div>
        {action ? (
          <div className="col-start-2 row-start-1 flex min-h-11 flex-wrap items-center justify-end gap-2 lg:min-h-8 @3xl:col-start-3">
            {action}
          </div>
        ) : null}
        <div className="col-span-full flex min-w-0 flex-col gap-2 @3xl:col-span-1 @3xl:col-start-2 @3xl:row-start-1">
          {children}
        </div>
      </div>
    </section>
  );
}
