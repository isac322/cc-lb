import { ApiError, apiErrorDetail } from '../../lib/api';
import { NoticeDetails } from './NoticeDetails';
import { Button, cx, Notice } from './primitives';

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

/** The same in one line, inside a field, a menu or a chart. */
export function LoadFailureLine({
  what,
  onRetry,
  retrying = false,
  className,
}: {
  what: string;
  onRetry?: (() => void) | undefined;
  retrying?: boolean;
  className?: string;
}) {
  return (
    <span
      role="alert"
      className={cx(
        'flex flex-wrap items-center gap-x-2 text-body-sm text-text-muted',
        className,
      )}
    >
      {`Could not load ${what}.`}
      {onRetry ? (
        <Button size="sm" variant="ghost" loading={retrying} onClick={onRetry}>
          Retry
        </Button>
      ) : null}
    </span>
  );
}
