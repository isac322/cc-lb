import { ChevronRight } from 'lucide-react';
import type { ReactNode } from 'react';

/** More about a problem, one click below what matters now. */
export function NoticeDetails({
  code,
  children,
}: {
  /** The server's own words. */
  code?: string | null;
  children?: ReactNode;
}) {
  if (!code && !children) return null;
  return (
    <details className="group/details">
      <summary className="-ml-0.5 flex min-h-11 w-fit cursor-pointer list-none items-center gap-1 rounded-xs text-body-sm text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-7 [&::-webkit-details-marker]:hidden">
        <ChevronRight
          aria-hidden="true"
          strokeWidth={1.75}
          className="size-3.5 transition-transform group-open/details:rotate-90 motion-reduce:transition-none"
        />
        Details
      </summary>
      {children ? (
        <div className="pb-1 pl-4 wrap-anywhere">{children}</div>
      ) : (
        <p className="pb-1 pl-4 font-mono text-data text-text-muted wrap-anywhere">
          {code}
        </p>
      )}
    </details>
  );
}
