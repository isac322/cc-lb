import { LoadFailure } from '../../ui/LoadFailure';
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
  const { failed, error, isFetching, retry } = useQuotaLatest();
  if (!failed) return null;
  return (
    <LoadFailure
      what="limits"
      error={error}
      stale={stale}
      retrying={isFetching}
      onRetry={() => {
        retry();
        onRetry?.();
      }}
    />
  );
}
