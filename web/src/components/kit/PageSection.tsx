import type { ReactNode } from 'react';
import { cx } from '../ui/primitives';

/** The sections of a page, one under the other. */
export function SectionStack({ children }: { children: ReactNode }) {
  return <div className="flex min-w-0 flex-col gap-16">{children}</div>;
}

/** One section of a page that has several: a heading over a full-width rule. */
export function PageSection({
  title,
  titleAddon,
  subtitle,
  tools,
  action,
  children,
}: {
  title: ReactNode;
  titleAddon?: ReactNode;
  subtitle?: ReactNode;
  /** Controls of the section. On phones they share the subtitle's line. */
  tools?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="min-w-0">
      <header
        className={cx(
          'flex min-h-10 flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b-2 border-border-strong pb-2',
          tools != null && 'max-sm:grid max-sm:grid-cols-[minmax(0,1fr)_auto]',
        )}
      >
        <div
          className={cx(
            'flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 gap-y-0.5 max-md:basis-auto',
            tools != null && 'max-sm:contents',
          )}
        >
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <h2 className="text-[1.125rem] leading-7 font-semibold text-text">
              {title}
            </h2>
            {titleAddon}
          </div>
          {subtitle ? (
            <div
              className={cx(
                'min-w-0 text-body text-text-muted',
                tools != null && 'max-sm:order-2 max-sm:text-caption',
              )}
              data-slot="section-subtitle"
            >
              {subtitle}
            </div>
          ) : null}
        </div>
        {tools == null ? null : (
          <div className="max-w-full shrink-0 max-sm:order-3">{tools}</div>
        )}
        {action ? (
          <div
            className={cx(
              'max-w-full shrink-0',
              tools != null && 'max-sm:order-1 max-sm:text-right',
            )}
          >
            {action}
          </div>
        ) : null}
      </header>
      {/* The gap to the next section closes a table; it needs no last line. */}
      <div className="flex min-w-0 flex-col gap-3 pt-4 [&_table>:last-child>tr:last-child]:border-b-0">
        {children}
      </div>
    </section>
  );
}
