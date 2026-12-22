import { useDesign } from '../../../designs/registry';
import type { UsageBucket } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  type PrincipalDefaultLimit,
  useUsage,
} from '../../../lib/queries';
import type { TimePreset } from '../../../lib/timePresets';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Button, Skeleton } from '../../ui/primitives';
import { CacheKeepaliveCard } from '../cache-keepalive/CacheKeepaliveCard';
import { capRange, capSentence, rangeStep } from './model';

/** What a cap of this kind counts, summed over the recorded usage. */
function counted(
  kind: PrincipalDefaultLimit['kind'],
  buckets: readonly UsageBucket[],
): number {
  let sum = 0;
  for (const bucket of buckets) {
    switch (kind) {
      case 'requests':
        sum += bucket.request_count;
        break;
      case 'input_tokens':
        sum += bucket.input_tokens;
        break;
      case 'output_tokens':
        sum += bucket.output_tokens;
        break;
      case 'total_tokens':
        sum += bucket.input_tokens + bucket.output_tokens;
        break;
      case 'cost_usd':
        sum += bucket.virtual_cost_micros;
        break;
      default:
    }
  }
  return sum;
}

const UNIT: Partial<Record<PrincipalDefaultLimit['kind'], string>> = {
  requests: ' requests',
  input_tokens: ' input tokens',
  output_tokens: ' output tokens',
  total_tokens: ' tokens',
};

/** Recorded use over the same window; mounted only when a window matches. */
function RecordedUse({
  cap,
  range,
  principalId,
}: {
  cap: PrincipalDefaultLimit;
  range: TimePreset;
  principalId: string;
}) {
  const numbers = useNumbers();
  const usage = useUsage(range, rangeStep(range), 'none', undefined, 'totals', {
    principalId,
  });
  if (usage.data === undefined) {
    return usage.isPending ? (
      <Skeleton as="span" className="inline-block h-3 w-40" />
    ) : (
      <>Recorded use unavailable</>
    );
  }
  const sum = counted(
    cap.kind,
    usage.data.series.flatMap((series) => series.buckets),
  );
  return (
    <>
      Recorded in {range}:{' '}
      <span className="text-text tabular-nums">
        {cap.kind === 'cost_usd'
          ? numbers.cost(sum)
          : `${numbers.exact(sum)}${UNIT[cap.kind] ?? ''}`}
      </span>
    </>
  );
}

function CapsSection({
  principal,
  onEdit,
}: {
  principal: Principal;
  onEdit: (() => void) | undefined;
}) {
  return (
    <DetailSection
      title="Caps"
      titleAddon={
        <HelpIcon
          label="How caps are counted"
          text="Every proxy key has its own count, so two keys can together use twice the cap. Cached input tokens do not count. Recorded use is the total of this principal."
        />
      }
      description="counted for each key"
      action={
        onEdit ? (
          <Button variant="ghost" className="lg:-mr-3" onClick={onEdit}>
            Edit caps
          </Button>
        ) : undefined
      }
    >
      <ul className="border-t border-row">
        {principal.default_limits.map((cap, index) => {
          const range = capRange(cap);
          return (
            <li
              key={index}
              className="flex min-h-12 flex-wrap items-center justify-between gap-x-6 gap-y-0.5 border-b border-row py-2.5 text-body"
            >
              <span className="font-medium text-text">{capSentence(cap)}</span>
              {range ? (
                <span className="text-text-muted">
                  <RecordedUse
                    cap={cap}
                    range={range}
                    principalId={principal.id}
                  />
                </span>
              ) : null}
            </li>
          );
        })}
      </ul>
    </DetailSection>
  );
}

export function UsageTab({
  principal,
  supportsKeepalive,
  onEditCaps,
}: {
  principal: Principal;
  supportsKeepalive: boolean;
  onEditCaps: (() => void) | undefined;
}) {
  const { PrincipalsActivity } = useDesign();
  return (
    <>
      {PrincipalsActivity ? (
        <PrincipalsActivity principalId={principal.id} />
      ) : null}
      {principal.default_limits.length > 0 ? (
        <CapsSection principal={principal} onEdit={onEditCaps} />
      ) : null}
      {supportsKeepalive ? <CacheKeepaliveCard principal={principal} /> : null}
    </>
  );
}
