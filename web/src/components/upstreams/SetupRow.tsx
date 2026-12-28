import { type ReactNode, useId } from 'react';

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
  'data-testid': testId,
}: {
  title: string;
  titleAddon?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
  'data-testid'?: string;
}) {
  const headingId = useId();
  return (
    <section
      aria-labelledby={headingId}
      data-testid={testId}
      className="@container border-b border-subtle"
    >
      <div className="flex flex-wrap items-start gap-x-4 gap-y-1 py-3 @3xl:grid @3xl:grid-cols-[minmax(0,15rem)_minmax(0,1fr)_auto]">
        <div className="flex min-h-11 min-w-0 flex-[1_1_8.75rem] flex-wrap items-center gap-x-2.5 gap-y-0.5 lg:min-h-8">
          <h3 id={headingId} className="text-title-section text-text">
            {title}
          </h3>
          {titleAddon}
        </div>
        {action ? (
          <div className="ml-auto flex min-h-11 flex-wrap items-center justify-end gap-2 lg:min-h-8 @3xl:col-start-3 @3xl:row-start-1">
            {action}
          </div>
        ) : null}
        <div className="flex min-w-0 basis-full flex-col gap-2 @3xl:col-start-2 @3xl:row-start-1">
          {children}
        </div>
      </div>
    </section>
  );
}
