import { ApiError, apiErrorDetail } from '../../lib/api';
import { NoticeDetails } from './NoticeDetails';
import { Button, Notice } from './primitives';

/**
 * A read that failed, where its data would stand. `stale` when older data is
 * still on screen. The server's words stay closed under "Details".
 */
export function LoadFailure({
  what,
  error,
  onRetry,
  stale = false,
  retrying = false,
  className,
}: {
  /** What is missing, in the page's words: "upstreams", "the audit entries". */
  what: string;
  error: unknown;
  onRetry: () => void;
  stale?: boolean;
  /** A retry is running. */
  retrying?: boolean;
  className?: string;
}) {
  const words =
    (error instanceof ApiError ? apiErrorDetail(error) : null) ??
    (error instanceof Error ? error.message : null);
  return (
    <Notice
      tone="warning"
      role={stale ? 'status' : 'alert'}
      title={`Could not ${stale ? 'refresh' : 'load'} ${what}`}
      action={
        <Button loading={retrying} onClick={onRetry}>
          Retry
        </Button>
      }
      {...(className === undefined ? {} : { className })}
    >
      {words ? <NoticeDetails code={words} /> : null}
    </Notice>
  );
}
