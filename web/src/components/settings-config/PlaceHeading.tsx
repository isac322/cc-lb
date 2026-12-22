import { type ReactNode, useId } from 'react';

/** Title of the chosen settings place and how its changes take effect. */
export function PlaceHeading({
  title,
  description,
  children,
}: {
  title: string;
  description: ReactNode;
  children?: ReactNode;
}) {
  return (
    <header className="flex flex-col gap-0.5 pb-5">
      <h2
        id="settings-place-title"
        tabIndex={-1}
        className="w-fit scroll-mt-4 rounded-xs text-title-section text-text outline-none focus-visible:outline-2 focus-visible:outline-accent"
      >
        {title}
      </h2>
      <p className="max-w-[75ch] text-body text-text-muted">{description}</p>
      {children}
    </header>
  );
}

/** A group of rows under a place. */
export function PlaceGroup({
  title,
  description,
  action,
  id,
  children,
}: {
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  id?: string;
  children: ReactNode;
}) {
  const titleId = useId();
  return (
    <section
      id={id}
      aria-labelledby={titleId}
      className="scroll-mt-[calc(var(--shell-top,0px)+1rem)] pb-10 last:pb-0"
    >
      <div className="flex min-h-8 flex-wrap items-center justify-between gap-x-4 gap-y-2 pb-2">
        <div className="min-w-0 flex-1 basis-60">
          <h3 id={titleId} className="text-title-card text-text">
            {title}
          </h3>
          {description ? (
            <p className="mt-0.5 max-w-[75ch] text-body-sm text-text-muted">
              {description}
            </p>
          ) : null}
        </div>
        {action}
      </div>
      {children}
    </section>
  );
}
