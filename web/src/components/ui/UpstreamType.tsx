import type { Upstream } from '../../lib/queries';
import { useUpstreamType } from '../../lib/upstreamType';
import { cx } from './primitives';

/** The quiet line under an upstream's name: "Claude Ultra", "API key". */
export function UpstreamType({
  upstream,
  className,
}: {
  /** The upstream, or its id. */
  upstream: Upstream | string;
  className?: string;
}) {
  const words = useUpstreamType()(upstream);
  return words === null ? null : (
    <span
      className={cx('block text-body-sm text-text-faint', className)}
      data-slot="upstream-type"
    >
      {words}
    </span>
  );
}
