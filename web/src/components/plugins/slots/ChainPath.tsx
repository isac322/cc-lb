import { Popover, PopoverContent, PopoverTrigger } from '@ui-sdk/react/popover';
import { Radio, RadioGroup, RadioIndicator } from '@ui-sdk/react/radio';
import { ArrowDown, ArrowUp, Plus, X } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type { PluginEntry } from '../../../lib/queries';
import { buttonClassName, cx, IconButton, Spinner } from '../../ui/primitives';
import { pluginSummary } from './model';

/**
 * The way of one request, drawn top to bottom: Request, the router filters in
 * order, the strategy, the upstream, the shape. A plain rule with arrows joins
 * the stops. Presentational: callers own the data and the writes.
 */
export function ChainPath({
  ariaLabel,
  children,
}: {
  ariaLabel: string;
  children: ReactNode;
}) {
  return (
    <ol aria-label={ariaLabel} className="@container flex min-w-0 flex-col">
      {children}
    </ol>
  );
}

function Stop({
  marker,
  last = false,
  children,
}: {
  marker?: ReactNode;
  last?: boolean;
  children: ReactNode;
}) {
  return (
    <li className="grid grid-cols-[1.25rem_minmax(0,1fr)] gap-x-3 @xl:gap-x-4">
      <div aria-hidden="true" className="flex flex-col items-center">
        <span className="flex h-5 shrink-0 items-center text-label tabular-nums text-text-muted">
          {marker ?? (
            <span className="size-2 rounded-full border-[1.5px] border-text-muted" />
          )}
        </span>
        {last ? null : (
          <span className="relative my-1 min-h-4 w-3 flex-1 text-subtle-strong">
            <span className="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-current" />
            <svg
              aria-hidden="true"
              viewBox="0 0 12 6"
              className="absolute bottom-0 left-0 h-1.5 w-3"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.25"
            >
              <path d="M2 1 6 5.2 10 1" />
            </svg>
          </span>
        )}
      </div>
      <div className={cx('min-w-0', !last && 'pb-6')}>{children}</div>
    </li>
  );
}

/** A named stop of the path: Request, strategy, upstream, shape. */
export function ChainNode({
  label,
  children,
  last,
}: {
  label: ReactNode;
  children?: ReactNode;
  last?: boolean;
}) {
  return (
    <Stop last={last}>
      <div className="text-body font-medium text-text">{label}</div>
      {children != null ? (
        <div className="mt-0.5 text-body text-text-muted">{children}</div>
      ) : null}
    </Stop>
  );
}

/**
 * One router filter in its place. Give it a stable key: after a move, focus
 * stays on the step (on the other arrow once it reaches an end) and the new
 * position is announced. After a removal the caller places focus.
 */
export function ChainStep({
  plugin,
  name,
  position,
  total,
  onMove,
  onRemove,
  onOpen,
  busy = false,
  removing = false,
  disabledReason,
  help,
}: {
  /** Undefined when the library no longer has it; `name` still shows. */
  plugin: PluginEntry | undefined;
  name: string;
  /** From 1. */
  position: number;
  total: number;
  onMove: (direction: -1 | 1) => void;
  onRemove: () => void;
  onOpen?: () => void;
  /** Another write is running: controls wait but keep focus. */
  busy?: boolean;
  removing?: boolean;
  disabledReason?: string;
  /** A help icon beside the name. */
  help?: ReactNode;
}) {
  const upRef = useRef<HTMLButtonElement>(null);
  const downRef = useRef<HTMLButtonElement>(null);
  const moved = useRef<-1 | 1 | null>(null);
  const [announcement, setAnnouncement] = useState('');

  // biome-ignore lint/correctness/useExhaustiveDependencies: runs when the step lands in its new place.
  useEffect(() => {
    if (moved.current === null) return;
    const [first, second] =
      moved.current === -1 ? [upRef, downRef] : [downRef, upRef];
    moved.current = null;
    (first.current ?? second.current)?.focus();
    setAnnouncement(`${name} is now step ${position} of ${total}`);
  }, [position]);

  const blocked = busy || disabledReason != null;
  const move = (direction: -1 | 1) => {
    if (blocked) return;
    moved.current = direction;
    onMove(direction);
  };
  const control = {
    'aria-disabled': blocked || undefined,
    title: disabledReason,
    className: cx(blocked && 'control-disabled'),
  };

  return (
    <Stop marker={position}>
      {/* The controls drop under the name when large text leaves it no room. */}
      <div className="flex flex-wrap justify-between gap-x-3 @xl:gap-x-6">
        <div className="flex min-w-0 flex-1 basis-28 flex-wrap items-baseline gap-x-2">
          {onOpen && plugin ? (
            <button
              type="button"
              data-plugin-id={plugin.id}
              // Level with the step's number, so it is one line tall on phones
              // too and only its touch area grows.
              className="press touch-target -my-0.5 min-h-6 rounded-sm text-left text-body font-medium text-accent-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              onClick={onOpen}
            >
              {name}
            </button>
          ) : (
            <span className="text-body font-medium text-text wrap-anywhere">
              {name}
            </span>
          )}
          {plugin?.is_builtin ? (
            <span className="text-body-sm text-text-faint">Built-in</span>
          ) : null}
          {help}
        </div>
        <div className="-my-3 flex min-w-0 flex-wrap items-start lg:-my-1.5">
          {position > 1 ? (
            <IconButton
              ref={upRef}
              label={`Move ${name} up`}
              {...control}
              onClick={() => move(-1)}
            >
              <ArrowUp aria-hidden="true" strokeWidth={1.75} />
            </IconButton>
          ) : null}
          {position < total ? (
            <IconButton
              ref={downRef}
              label={`Move ${name} down`}
              {...control}
              onClick={() => move(1)}
            >
              <ArrowDown aria-hidden="true" strokeWidth={1.75} />
            </IconButton>
          ) : null}
          <IconButton
            label={`Remove ${name}`}
            {...control}
            onClick={() => {
              if (!blocked) onRemove();
            }}
          >
            {removing ? (
              <Spinner className="size-4" />
            ) : (
              <X aria-hidden="true" strokeWidth={1.75} />
            )}
          </IconButton>
        </div>
      </div>
      <p className="mt-0.5 max-w-[65ch] text-body text-text-muted">
        {pluginSummary(plugin)}
      </p>
      <span role="status" className="sr-only">
        {announcement}
      </span>
    </Stop>
  );
}

/** The stop between the last filter and the strategy that adds a filter. */
export function ChainAdd({ children }: { children: ReactNode }) {
  return (
    <Stop
      marker={<Plus className="size-4 text-text-faint" strokeWidth={1.75} />}
    >
      <div className="-my-3 -ml-3 lg:-my-1.5">{children}</div>
    </Stop>
  );
}

/** "Add a filter": every router plugin with its purpose. */
export function AddFilterMenu({
  plugins,
  usedIds,
  onAdd,
  busy = false,
  label = 'Add a filter',
}: {
  /** Router-capable plugins. */
  plugins: readonly PluginEntry[];
  usedIds: ReadonlySet<string>;
  onAdd: (plugin: PluginEntry) => void;
  busy?: boolean;
  label?: string;
}) {
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        disabled={busy}
        className={cx(buttonClassName('ghost'), busy && 'control-disabled')}
      >
        {label}
      </PopoverTrigger>
      <PopoverContent
        align="start"
        sideOffset={6}
        collisionPadding={8}
        aria-label={label}
        container={typeof document === 'undefined' ? undefined : document.body}
        className="glass-strong z-50 max-h-[min(24rem,var(--available-height))] w-[min(24rem,calc(100vw-1rem))] overflow-y-auto rounded-md p-1 outline-none"
      >
        {plugins.length === 0 ? (
          <p className="px-2.5 py-2 text-body text-text-muted">
            No plugin in the library chooses an upstream yet. Upload one first.
          </p>
        ) : (
          plugins.map((plugin) => {
            const used = usedIds.has(plugin.id);
            return (
              <button
                key={plugin.id}
                type="button"
                disabled={used}
                onClick={() => {
                  setOpen(false);
                  onAdd(plugin);
                }}
                className="flex min-h-11 w-full flex-col justify-center rounded-sm px-2.5 py-2 text-left focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2 enabled:hover:bg-raise-2"
              >
                <span className="flex w-full items-baseline justify-between gap-3">
                  <span
                    className={cx(
                      'text-body font-medium wrap-anywhere',
                      used ? 'text-text-faint' : 'text-text',
                    )}
                  >
                    {plugin.name}
                  </span>
                  {used ? (
                    <span className="shrink-0 text-body-sm text-text-faint">
                      Already added
                    </span>
                  ) : null}
                </span>
                <span
                  className={cx(
                    'text-body-sm',
                    used ? 'text-text-faint' : 'text-text-muted',
                  )}
                >
                  {pluginSummary(plugin)}
                </span>
              </button>
            );
          })
        )}
      </PopoverContent>
    </Popover>
  );
}

export interface ChoiceOption {
  value: string;
  name: string;
  description?: ReactNode;
  /** Faint text after the name: "Built-in". */
  badge?: ReactNode;
}

/** One choice out of a few, each explained: a radio group of plain rows. */
export function ChoiceRows({
  ariaLabel,
  options,
  value,
  onChange,
  disabled = false,
  pendingValue = null,
}: {
  ariaLabel: string;
  options: readonly ChoiceOption[];
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  /** The choice being saved. */
  pendingValue?: string | null;
}) {
  // While a choice is saved the group keeps its look and its focus and only
  // ignores further picks. A read-only group dims, except the name of the
  // current choice, which is still the answer.
  const saving = pendingValue != null;
  const dim = disabled && !saving;
  return (
    <RadioGroup
      aria-label={ariaLabel}
      aria-busy={saving || undefined}
      className="-mx-2 flex flex-col"
      disabled={dim}
      readOnly={saving}
      value={value}
      onValueChange={(next) => {
        if (typeof next === 'string' && !saving) onChange(next);
      }}
    >
      {options.map((option) => (
        <label
          key={option.value}
          className={cx(
            'flex min-h-11 items-start gap-3 rounded-sm px-2 py-3 lg:min-h-8 lg:py-2',
            dim
              ? 'cursor-not-allowed'
              : saving
                ? 'cursor-progress'
                : 'cursor-pointer hover:bg-hover-bg',
          )}
        >
          <Radio
            className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            disabled={dim}
            value={option.value}
          >
            {pendingValue === option.value ? (
              <Spinner className="size-4" />
            ) : (
              <span
                className={cx(
                  'flex size-4 items-center justify-center rounded-full border',
                  dim
                    ? 'border-border-disabled'
                    : option.value === value
                      ? 'border-text'
                      : 'border-subtle-strong',
                )}
              >
                <RadioIndicator
                  className={cx(
                    'size-2 rounded-full',
                    dim ? 'bg-text-disabled' : 'bg-text',
                  )}
                />
              </span>
            )}
          </Radio>
          <span className="min-w-0 flex-1">
            <span className="flex flex-wrap items-baseline gap-x-2">
              <span
                className={cx(
                  'text-body font-medium wrap-anywhere',
                  !dim
                    ? 'text-text'
                    : option.value === value
                      ? 'text-text-muted'
                      : 'text-text-disabled',
                )}
              >
                {option.name}
              </span>
              {option.badge ? (
                <span className="text-body-sm text-text-faint">
                  {option.badge}
                </span>
              ) : null}
            </span>
            {option.description ? (
              <span
                className={cx(
                  'mt-0.5 block max-w-[65ch] text-body-sm',
                  dim ? 'text-text-disabled' : 'text-text-muted',
                )}
              >
                {option.description}
              </span>
            ) : null}
          </span>
        </label>
      ))}
    </RadioGroup>
  );
}

const NO_SHAPE = 'none';

/** None or one shape plugin. `value` is the plugin's ID, or null for none. */
export function ShapeChoice({
  plugins,
  value,
  onChange,
  disabled,
  pendingValue,
}: {
  /** Shape-capable plugins. */
  plugins: readonly PluginEntry[];
  value: string | null;
  onChange: (pluginId: string | null) => void;
  disabled?: boolean;
  /** The plugin ID being saved; null while "None" is; undefined when idle. */
  pendingValue?: string | null;
}) {
  const missing =
    value !== null && !plugins.some((plugin) => plugin.id === value)
      ? [{ value, name: value, description: pluginSummary(undefined) }]
      : [];
  return (
    <ChoiceRows
      ariaLabel="Shape plugin"
      disabled={disabled}
      value={value ?? NO_SHAPE}
      pendingValue={
        pendingValue === undefined ? null : (pendingValue ?? NO_SHAPE)
      }
      onChange={(next) => onChange(next === NO_SHAPE ? null : next)}
      options={[
        {
          value: NO_SHAPE,
          name: 'None',
        },
        ...missing,
        ...plugins.map((plugin) => ({
          value: plugin.id,
          name: plugin.name,
          badge: plugin.is_builtin ? 'Built-in' : undefined,
          description: pluginSummary(plugin),
        })),
      ]}
    />
  );
}
