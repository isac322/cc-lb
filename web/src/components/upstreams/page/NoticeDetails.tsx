/** The server's own words for a problem, one click below ours. */
export function NoticeDetails({ code }: { code: string | null | undefined }) {
  if (!code) return null;
  return (
    <details className="mt-1">
      <summary className="touch-target w-fit cursor-pointer rounded-xs text-body-sm text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2">
        Details
      </summary>
      <p className="mt-1 font-mono text-data text-text-muted wrap-anywhere">
        {code}
      </p>
    </details>
  );
}
