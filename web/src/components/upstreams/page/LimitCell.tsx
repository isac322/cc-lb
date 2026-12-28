import { resetText } from '../../../lib/limitVerdict';
import { useNumbers } from '../../../lib/numbers';
import { formatQuotaPercent } from '../../../lib/quotaSeverity';
import type { LimitView } from '../../../lib/upstreamState';
import {
  type LimitRowData,
  limitRowOf,
  UsedPercent,
} from '../../kit/LimitRows';
import { Lane } from '../../ui/Lane';
import { urgentLimit } from './UpstreamRow';

/** One upstream's limits warn once, on the most urgent. */
export function limitRow(
  limit: LimitView,
  limits: readonly LimitView[],
): LimitRowData {
  const row = limitRowOf(limit);
  return row.severity === 'warn' && limit !== urgentLimit(limits)
    ? { ...row, severity: 'ok' }
    : row;
}

/** One limit of one upstream, wherever upstreams stand side by side. */
export function LimitCell({
  limits,
  window,
}: {
  limits: readonly LimitView[];
  window: string;
}) {
  const { momentLabel } = useNumbers();
  const limit = limits.find((candidate) => candidate.window === window);
  const row = limit ? limitRow(limit, limits) : undefined;
  if (!row || row.status || row.usedPct === null) {
    return (
      <span className="text-text-faint">{row?.status ?? 'Not reported'}</span>
    );
  }
  const { usedPct, pacePct, resetsAt, note } = row;
  const now = Date.now() / 1000;
  const ahead = resetsAt !== null && resetsAt > now;
  return (
    <span className="block min-w-0">
      <span className="flex h-5 items-center gap-2.5">
        <Lane
          size="sm"
          window={window}
          usedPct={usedPct}
          pacePct={pacePct}
          label={row.name}
          valueText={[
            `${formatQuotaPercent(usedPct)} used`,
            pacePct === null
              ? null
              : `even pace ${formatQuotaPercent(pacePct)}`,
          ]
            .filter(Boolean)
            .join(', ')}
        />
        {/* Room for "100%" and its mark, so equal use draws equally long. */}
        <UsedPercent
          usedPct={usedPct}
          severity={row.severity}
          className="w-12 shrink-0"
        />
      </span>
      {note ? (
        <span className="block text-body-sm text-text-muted">{note}</span>
      ) : null}
      {/* The note already says that the reading is old. */}
      {note && resetsAt !== null && !ahead ? null : (
        <span
          className="block text-body-sm text-text-faint tabular-nums"
          title={
            resetsAt === null ? undefined : `Resets ${momentLabel(resetsAt)}`
          }
        >
          {ahead ? `Resets in ${resetText(row, now)}` : resetText(row, now)}
        </span>
      )}
    </span>
  );
}
