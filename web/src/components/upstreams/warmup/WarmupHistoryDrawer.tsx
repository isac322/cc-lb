import { Button as SdkButton } from '@ui-sdk/react/button';
import { ChevronLeft, X } from 'lucide-react';
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { COPY } from '../../../lib/copy/warmup';
import { useNumbers } from '../../../lib/numbers';
import {
  type Upstream,
  useWarmupAttempts,
  type WarmupAttempt,
  type WarmupAttemptStatus,
  type WarmupLane,
} from '../../../lib/queries';
import {
  Button,
  cx,
  Drawer,
  EmptyState,
  IconButton,
  Notice,
  SegmentedControl,
  Skeleton,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { OUTCOME_LABEL, REASON_LABEL } from './parts/copy';
import {
  formatDuration,
  formatFreshnessLine,
  OUTCOME_SEVERITY,
  SEVERITY_TEXT_CLASS,
} from './parts/warmupViewModel';

export type WarmupLaneFilter = WarmupLane | 'all';

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  upstream: Upstream;
  /** The upstream's lanes; the lane filter appears only when there are two or more. */
  lanes?: readonly WarmupLane[];
  laneFilter?: WarmupLaneFilter;
  onLaneFilterChange?: (lane: WarmupLaneFilter) => void;
  /** The run to open with; the caller keys the drawer by it. */
  initialAttempt?: WarmupAttempt | null;
}

type Horizon = '24h' | '7d' | 'all';
const NOT_RECORDED = 'Not recorded';

const HORIZON_SECS: Record<Exclude<Horizon, 'all'>, number> = {
  '24h': 86400,
  '7d': 7 * 86400,
};

const OUTCOME_OPTIONS: { value: WarmupAttemptStatus | 'all'; label: string }[] =
  [
    { value: 'all', label: 'All' },
    { value: 'success', label: 'Worked' },
    { value: 'transient_failure', label: 'Will retry' },
    { value: 'permanent_failure', label: 'Failed' },
    { value: 'skipped', label: 'Skipped' },
  ];

const HORIZON_OPTIONS: { value: Horizon; label: string }[] = [
  { value: '24h', label: '24h' },
  { value: '7d', label: '7d' },
  { value: 'all', label: 'All' },
];

const HORIZON_WORDS: Record<Horizon, string> = {
  '24h': 'in the last 24 hours',
  '7d': 'in the last 7 days',
  all: 'recorded',
};

const ATTEMPT_SKELETON_ROWS = [0, 1, 2, 3, 4] as const;
const NO_LANES: readonly WarmupLane[] = [];

/** "12 runs in the last 24 hours: 8 worked, 3 failed, 1 skipped." */
function HistorySummary({
  attempts,
  horizon,
  hasMore,
  isPending,
}: {
  attempts: readonly WarmupAttempt[];
  horizon: Horizon;
  hasMore: boolean;
  isPending: boolean;
}) {
  if (isPending) return <Skeleton className="h-5 w-72 max-w-full" />;
  let worked = 0;
  let failed = 0;
  let skipped = 0;
  const reasons = new Map<string, number>();
  for (const attempt of attempts) {
    if (attempt.status === 'success') worked++;
    else if (attempt.status === 'skipped') skipped++;
    else {
      failed++;
      const reason = attempt.reason
        ? REASON_LABEL[attempt.reason]
        : 'reason not recorded';
      reasons.set(reason, (reasons.get(reason) ?? 0) + 1);
    }
  }
  const top = [...reasons].sort((a, b) => b[1] - a[1])[0];
  return (
    <p className="text-body text-text-muted">
      <span className="font-medium text-text">
        {attempts.length} {attempts.length === 1 ? 'run' : 'runs'}
      </span>{' '}
      {hasMore ? 'loaded' : HORIZON_WORDS[horizon]}
      {attempts.length > 0
        ? `: ${worked} worked, ${failed} failed, ${skipped} skipped.`
        : '.'}
      {top ? (
        <span data-testid="warmup-history-dominant-failure-slot">
          {' '}
          Most common failure: {top[0]} ({top[1]}).
        </span>
      ) : null}
    </p>
  );
}

function FilterGroup({
  label,
  testId,
  children,
}: {
  label: string;
  testId?: string;
  children: ReactNode;
}) {
  return (
    <div
      className="flex flex-wrap items-center gap-x-2 gap-y-1"
      data-testid={testId}
    >
      <span className="text-body-sm text-text-faint">{label}</span>
      {children}
    </div>
  );
}

export function WarmupHistoryDrawer({
  open,
  onOpenChange,
  upstream,
  lanes = NO_LANES,
  laneFilter = 'all',
  onLaneFilterChange,
  initialAttempt = null,
}: Props) {
  const [filter, setFilter] = useState<WarmupAttemptStatus | 'all'>('all');
  // The run opened from the section may be older than a day.
  const [horizon, setHorizon] = useState<Horizon>(
    initialAttempt ? 'all' : '24h',
  );
  const [selected, setSelected] = useState(initialAttempt);
  const multiLane = lanes.length > 1;
  const lane = multiLane && laneFilter !== 'all' ? laneFilter : null;
  const sinceUnixSecs = useMemo(
    () =>
      open && horizon !== 'all'
        ? Math.floor(Date.now() / 1000) - HORIZON_SECS[horizon]
        : undefined,
    [open, horizon],
  );
  const query = useWarmupAttempts(
    upstream.id,
    {
      status: filter === 'all' ? null : filter,
      lane,
      limit: 50,
      sinceUnixSecs,
    },
    open,
  );
  const allAttempts = useMemo(
    () => query.data?.pages.flatMap((p) => p.attempts ?? []) ?? [],
    [query.data],
  );
  const handleOpenChange = (next: boolean) => {
    if (!next) setSelected(null);
    onOpenChange(next);
  };

  return (
    <Drawer
      open={open}
      onOpenChange={handleOpenChange}
      title="Warm-up history"
      description={upstream.name}
      width="xl"
      bodyScroll={false}
    >
      <div
        data-testid="warmup-history-drawer"
        className="flex h-full min-h-0 flex-col"
      >
        <div
          className={cx(
            'flex shrink-0 flex-col gap-3 border-b border-subtle px-4 py-3',
            selected && 'max-md:hidden',
          )}
        >
          <div className="flex flex-wrap items-center gap-x-6 gap-y-2">
            <FilterGroup label="Range">
              <SegmentedControl
                ariaLabel="History range"
                size="sm"
                value={horizon}
                onChange={(next) => {
                  setSelected(null);
                  setHorizon(next);
                }}
                options={HORIZON_OPTIONS}
              />
            </FilterGroup>
            <FilterGroup label="Result">
              <SegmentedControl
                ariaLabel="Result"
                size="sm"
                value={filter}
                onChange={(next) => {
                  setSelected(null);
                  setFilter(next);
                }}
                options={OUTCOME_OPTIONS}
              />
            </FilterGroup>
            {multiLane && onLaneFilterChange ? (
              <FilterGroup
                label={COPY.laneFilterLabel}
                testId="warmup-history-lane-filter"
              >
                <SegmentedControl
                  ariaLabel={COPY.laneFilterLabel}
                  size="sm"
                  value={laneFilter}
                  onChange={(next) => {
                    setSelected(null);
                    onLaneFilterChange(next);
                  }}
                  options={[
                    { value: 'all', label: COPY.laneHistoryAllOption },
                    ...lanes.map((l) => ({
                      value: l,
                      label: COPY.laneShortLabels[l],
                    })),
                  ]}
                />
              </FilterGroup>
            ) : null}
          </div>
          {query.isError && allAttempts.length === 0 ? null : (
            <HistorySummary
              attempts={allAttempts}
              horizon={horizon}
              hasMore={query.hasNextPage}
              isPending={query.isPending}
            />
          )}
        </div>
        {/* Phones show the list or one run, never both side by side. */}
        <div className="flex min-h-0 flex-1">
          <div
            className={cx(
              'min-w-0 overflow-y-auto px-4 py-2',
              selected
                ? 'max-md:hidden md:w-[44%] md:shrink-0 md:border-r md:border-subtle'
                : 'flex-1',
            )}
          >
            {query.isError ? (
              <Notice
                tone="danger"
                className="my-2"
                title="Could not load the warm-up history"
                action={
                  <Button
                    loading={query.isFetching}
                    onClick={() => void query.refetch()}
                  >
                    Retry
                  </Button>
                }
              >
                {query.error instanceof Error ? query.error.message : null}
              </Notice>
            ) : null}
            {query.isPending ? (
              <ul
                aria-hidden="true"
                className="divide-y divide-border-row"
                data-testid="warmup-attempt-skeleton-list"
              >
                {ATTEMPT_SKELETON_ROWS.map((row) => (
                  <li
                    key={row}
                    data-testid="warmup-attempt-skeleton-row"
                    className="flex flex-col gap-1.5 py-3"
                  >
                    <Skeleton className="h-4 w-40" />
                    <Skeleton className="h-4 w-56" />
                  </li>
                ))}
              </ul>
            ) : allAttempts.length === 0 ? (
              query.isError ? null : (
                <EmptyState
                  title={
                    filter === 'all'
                      ? 'No warm-up ran in this range'
                      : 'No run with this result'
                  }
                  description={
                    horizon === 'all'
                      ? 'Runs show up here after the first warm-up.'
                      : 'Choose a longer range to see older runs.'
                  }
                  action={
                    horizon === 'all' && filter === 'all' ? undefined : (
                      <Button
                        onClick={() => {
                          setFilter('all');
                          setHorizon('all');
                        }}
                      >
                        Show all runs
                      </Button>
                    )
                  }
                />
              )
            ) : (
              <ul className="divide-y divide-border-row">
                {allAttempts.map((attempt) => (
                  <AttemptListRow
                    key={attempt.id}
                    attempt={attempt}
                    showLane={multiLane && lane === null}
                    isSelected={selected?.id === attempt.id}
                    onSelect={() => setSelected(attempt)}
                  />
                ))}
              </ul>
            )}
            {query.hasNextPage ? (
              <div className="py-3">
                <Button
                  onClick={() => void query.fetchNextPage()}
                  loading={query.isFetchingNextPage}
                >
                  Load older runs
                </Button>
              </div>
            ) : null}
          </div>
          {selected ? (
            <div className="min-w-0 flex-1 overflow-y-auto">
              <AttemptDetail
                key={selected.id}
                attempt={selected}
                showLane={multiLane}
                onClose={() => setSelected(null)}
              />
            </div>
          ) : null}
        </div>
      </div>
    </Drawer>
  );
}

function AttemptListRow({
  attempt,
  showLane,
  isSelected,
  onSelect,
}: {
  attempt: WarmupAttempt;
  /** Name the lane when the list mixes lanes. */
  showLane: boolean;
  isSelected: boolean;
  onSelect: () => void;
}) {
  const facts = [
    showLane ? COPY.laneShortLabels[attempt.lane] : null,
    attempt.trigger === 'manual' ? 'run by hand' : null,
  ].filter(Boolean);
  return (
    <li className="py-0.5">
      <SdkButton
        type="button"
        onClick={onSelect}
        className="gate-quiet -mx-2.5 flex w-[calc(100%+1.25rem)] flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5 px-2.5 py-2 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
        aria-current={isSelected ? 'true' : undefined}
      >
        <span
          className={cx(
            'text-body font-medium',
            SEVERITY_TEXT_CLASS[OUTCOME_SEVERITY[attempt.status]],
          )}
        >
          <span
            aria-hidden="true"
            className={cx(
              'status-dot mr-1.5',
              OUTCOME_SEVERITY[attempt.status],
            )}
          />
          {OUTCOME_LABEL[attempt.status]}
        </span>
        <span className="text-body-sm text-text-faint">
          <RelativeTime ts={attempt.attempted_at_unix_secs * 1000} />
        </span>
        <span className="basis-full text-body-sm text-text-muted">
          {attempt.reason
            ? REASON_LABEL[attempt.reason]
            : 'reason not recorded'}
          {facts.length > 0 ? (
            <span
              className="text-text-faint"
              data-testid={showLane ? 'warmup-attempt-lane' : undefined}
            >
              {`, ${facts.join(', ')}`}
            </span>
          ) : null}
        </span>
      </SdkButton>
    </li>
  );
}

function AttemptDetail({
  attempt,
  showLane,
  onClose,
}: {
  attempt: WarmupAttempt;
  showLane: boolean;
  onClose: () => void;
}) {
  const { momentLabel } = useNumbers();
  const titleRef = useRef<HTMLHeadingElement>(null);
  useEffect(() => titleRef.current?.focus({ preventScroll: true }), []);
  const line = formatFreshnessLine(attempt);
  // Skip the sentence when it only repeats the title's reason.
  const explanation =
    attempt.reason &&
    line.replace(/\.$/, '').toLowerCase() ===
      REASON_LABEL[attempt.reason].toLowerCase()
      ? null
      : line;
  const completed = attempt.completed_at_unix_secs;
  const took =
    completed != null ? completed - attempt.attempted_at_unix_secs : null;
  const lateBy = attempt.scheduled_for_unix_secs
    ? attempt.attempted_at_unix_secs - attempt.scheduled_for_unix_secs
    : null;
  const facts: { label: string; value: ReactNode; testId?: string }[] = [
    {
      label: 'Time',
      value: momentLabel(attempt.attempted_at_unix_secs),
    },
    ...(showLane
      ? [
          {
            label: COPY.laneFilterLabel,
            value: COPY.laneLabels[attempt.lane],
            testId: 'warmup-attempt-detail-lane',
          },
        ]
      : []),
    {
      label: 'Started by',
      value:
        attempt.trigger === 'manual'
          ? 'Run now'
          : lateBy != null && lateBy > 60
            ? `Schedule, ${formatDuration(lateBy)} late`
            : 'Schedule',
    },
    {
      label: 'Took',
      value:
        took == null
          ? NOT_RECORDED
          : took > 0
            ? formatDuration(took)
            : 'Under 1 second',
    },
    {
      label: 'HTTP status',
      value: attempt.http_status ?? 'No answer recorded',
    },
  ];
  const technical: { label: string; value: string }[] = [
    { label: 'Dispatch', value: attempt.dispatch_kind ?? NOT_RECORDED },
    {
      label: 'Cycle',
      value:
        attempt.cycle_key == null
          ? NOT_RECORDED
          : attempt.expected_cycle_key != null &&
              attempt.cycle_key !== attempt.expected_cycle_key
            ? `${attempt.cycle_key} (expected ${attempt.expected_cycle_key})`
            : String(attempt.cycle_key),
    },
    {
      label: 'Server',
      value:
        attempt.lease_holder && attempt.lease_holder !== attempt.replica_id
          ? `${attempt.replica_id ?? NOT_RECORDED} (lease held by ${attempt.lease_holder})`
          : (attempt.replica_id ?? NOT_RECORDED),
    },
    {
      label: 'Settings revision',
      value: String(attempt.upstream_spec_revision),
    },
    ...(attempt.dialect_plugin
      ? [
          {
            label: 'Request plugin',
            value: [
              attempt.dialect_plugin.wasm_registry_id,
              attempt.dialect_plugin.wire_version != null
                ? `wire v${attempt.dialect_plugin.wire_version}`
                : null,
              attempt.dialect_plugin.config_set ? 'own settings' : null,
            ]
              .filter(Boolean)
              .join(', '),
          },
        ]
      : []),
  ];
  return (
    <div className="flex flex-col gap-5 px-4 py-3 md:px-6">
      <SdkButton
        type="button"
        onClick={onClose}
        className="-ml-1 flex min-h-11 w-fit items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent md:hidden"
      >
        <ChevronLeft aria-hidden="true" className="size-4" strokeWidth={1.75} />
        All runs
      </SdkButton>
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h3
            ref={titleRef}
            tabIndex={-1}
            className={cx(
              'rounded-xs text-title-section outline-none focus-visible:outline-2 focus-visible:outline-accent',
              SEVERITY_TEXT_CLASS[OUTCOME_SEVERITY[attempt.status]],
            )}
          >
            {OUTCOME_LABEL[attempt.status]}
            {attempt.reason ? `: ${REASON_LABEL[attempt.reason]}` : ''}
          </h3>
          {explanation ? (
            <p className="mt-1 text-body text-text-muted">{explanation}</p>
          ) : null}
        </div>
        <IconButton
          label="Close run details"
          className="max-md:hidden"
          onClick={onClose}
        >
          <X aria-hidden="true" strokeWidth={1.75} />
        </IconButton>
      </div>
      <FactList facts={facts} />
      <section>
        <h4 className="mb-1 text-label text-text-muted">Technical details</h4>
        <FactList facts={technical} mono />
      </section>
    </div>
  );
}

function FactList({
  facts,
  mono = false,
}: {
  facts: readonly { label: string; value: ReactNode; testId?: string }[];
  mono?: boolean;
}) {
  return (
    <dl className="@container divide-y divide-border-row border-y border-border-row">
      {facts.map((fact) => (
        <div
          key={fact.label}
          className="grid gap-x-4 py-2 @xs:grid-cols-[8.5rem_minmax(0,1fr)]"
        >
          <dt className="text-body-sm text-text-muted">{fact.label}</dt>
          <dd
            data-testid={fact.testId}
            className={cx(
              'min-w-0 text-text wrap-anywhere',
              mono && fact.value !== NOT_RECORDED
                ? 'font-mono text-caption font-normal'
                : 'text-body-sm',
            )}
          >
            {fact.value}
          </dd>
        </div>
      ))}
    </dl>
  );
}
