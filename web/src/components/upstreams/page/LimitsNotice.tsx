import { Button, Notice } from '../../ui/primitives';
import { useQuotaLatest } from './useQuotaLatest';

/** Says that limits could not be read; nothing while the reads work. */
export function LimitsNotice({
  stale,
  onRetry,
}: {
  /** Readings from an earlier answer are still shown. */
  stale: boolean;
  /** Asks again for what else the page shows of limits. */
  onRetry?: () => void;
}) {
  const { failed, isFetching, retry } = useQuotaLatest();
  if (!failed) return null;
  return (
    <Notice
      title={stale ? 'Could not refresh limits' : 'Could not load limits'}
      action={
        <Button
          loading={isFetching}
          onClick={() => {
            retry();
            onRetry?.();
          }}
        >
          Retry
        </Button>
      }
    >
      {stale ? 'Last readings that loaded.' : null}
    </Notice>
  );
}
