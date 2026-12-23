import type { ComponentProps, ReactNode } from 'react';
import {
  type PreviewVariant,
  usePreviewVariant,
} from '../../lib/previewVariants';
import { cx, Section } from '../ui/primitives';

/** The distance between two sections, by how a section marks its own edge. */
const STACK: Record<PreviewVariant<'sections'>, string> = {
  panels: 'gap-6',
  bands: 'gap-16',
  plain: 'gap-10',
};

/** The sections of a page, one under the other. */
export function SectionStack({ children }: { children: ReactNode }) {
  const look = usePreviewVariant('sections');
  return (
    <div className={cx('flex min-w-0 flex-col', STACK[look])}>{children}</div>
  );
}

/**
 * One section of a page that has several. `panels` gives it a surface with a
 * header strip, `bands` a heading over a full-width rule, `plain` neither.
 */
export function PageSection({
  flush = false,
  ...props
}: ComponentProps<typeof Section> & {
  /** The content brings its own padding to the panel's edges. */
  flush?: boolean;
}) {
  const look = usePreviewVariant('sections');
  if (look === 'plain') return <Section {...props} />;

  const { title, titleAddon, subtitle, action, children, className } = props;
  const panel = look === 'panels';
  return (
    <section
      className={cx(
        'min-w-0',
        panel && 'rounded-md border border-(--raise-line)',
        className,
      )}
    >
      <header
        className={cx(
          'flex flex-wrap items-center justify-between gap-x-4 gap-y-1',
          panel
            ? 'min-h-11 rounded-t-[inherit] border-b border-(--raise-line) bg-raise px-4 py-1.5'
            : 'min-h-10 border-b-2 border-border-strong pb-2',
        )}
      >
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 gap-y-0.5 max-md:basis-auto">
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <h2
              className={cx(
                'text-text',
                panel
                  ? 'text-title-section'
                  : 'text-[1.125rem] leading-7 font-semibold',
              )}
            >
              {title}
            </h2>
            {titleAddon}
          </div>
          {subtitle ? (
            <div
              className="min-w-0 text-body text-text-muted"
              data-slot="section-subtitle"
            >
              {subtitle}
            </div>
          ) : null}
        </div>
        {action ? <div className="max-w-full shrink-0">{action}</div> : null}
      </header>
      <div
        className={cx(
          // The section's own edge closes its table.
          'flex min-w-0 flex-col gap-3 [&_table>:last-child>tr:last-child]:border-b-0',
          panel ? !flush && 'px-4 py-3' : 'pt-4',
        )}
      >
        {children}
      </div>
    </section>
  );
}
