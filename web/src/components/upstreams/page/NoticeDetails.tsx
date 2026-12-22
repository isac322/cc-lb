import { ChevronRight } from 'lucide-react';

/** The server's own words for a problem, one click below ours. */
export function NoticeDetails({ code }: { code: string | null | undefined }) {
  if (!code) return null;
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
      <p className="pb-1 pl-4 font-mono text-data text-text-muted wrap-anywhere">
        {code}
      </p>
    </details>
  );
}
