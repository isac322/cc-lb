import { ArrowRight } from 'lucide-react';
import { useId } from 'react';
import { useLocale } from '../../lib/locale';
import { describeProviders } from './AdminProviders';
import { ConfigKey, Risk } from './SettingRowView';
import {
  ADMIN_PROVIDERS_PATH,
  CONFIG_PLACES,
  formatSetting,
  hiddenUrlPaths,
  overrideSource,
  type SettingChange,
} from './settingRows';

function sideText(
  change: SettingChange,
  side: 'before' | 'after',
  replaced: boolean,
  locale: string,
): string {
  const value = change[side];
  if (side === 'after' && replaced) return 'New value, not shown';
  if (side === 'after' && change.missing) return 'Needs a value';
  if (hiddenUrlPaths(value).length > 0) return 'Not shown';
  if (change.secret) {
    return value === undefined || value === null || value === ''
      ? 'Not set'
      : 'Stored value, not shown';
  }
  if (change.path === ADMIN_PROVIDERS_PATH)
    return describeProviders(value, locale);
  if (value === undefined || value === null)
    return change.fallback === undefined
      ? 'Not set'
      : `${formatSetting(change.path, change.fallback, locale)} (default)`;
  return formatSetting(change.path, value, locale);
}

function ChangeItem({
  change,
  replaced,
}: {
  change: SettingChange;
  replaced: boolean;
}) {
  const { effective: locale } = useLocale();
  return (
    <li className="flex flex-col gap-1 border-b border-subtle py-3 last:border-b-0">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
        <span className="text-body font-medium text-text">{change.name}</span>
        <span className="min-w-0 text-text-faint">
          <ConfigKey path={change.path} />
        </span>
      </div>
      <div className="flex flex-wrap items-baseline gap-x-2 text-body [overflow-wrap:anywhere]">
        <span className="min-w-0 text-text-muted">
          <span className="sr-only">From </span>
          {sideText(change, 'before', replaced, locale)}
        </span>
        <ArrowRight
          aria-hidden="true"
          strokeWidth={1.75}
          className="size-3.5 shrink-0 self-center text-text-faint"
        />
        <span className="min-w-0 text-text">
          <span className="sr-only">to </span>
          {sideText(change, 'after', replaced, locale)}
        </span>
      </div>
      {change.override ? (
        <p className="text-body-sm text-text-muted">
          {`No effect while set by ${overrideSource(change.override)}`}
        </p>
      ) : null}
      {change.risk ? <Risk>{change.risk}</Risk> : null}
    </li>
  );
}

/** Changes of the config file by place, with those to check first on top. */
export function ChangeList({
  changes,
  replacedPaths = [],
  kept = [],
  'data-testid': testId,
}: {
  changes: readonly SettingChange[];
  /** Secrets with a newly typed value. */
  replacedPaths?: readonly string[];
  /** Differences that stay out of the file. */
  kept?: readonly SettingChange[];
  'data-testid'?: string;
}) {
  const id = useId();
  const groups = [
    {
      id: 'risky',
      label: 'Check these first',
      items: changes.filter((change) => change.risk !== null),
    },
    ...CONFIG_PLACES.map((place) => ({
      id: place.id as string,
      label: place.label,
      items: changes.filter(
        (change) => change.risk === null && change.place === place.id,
      ),
    })),
    { id: 'kept', label: 'Not restored', items: kept },
  ].filter((group) => group.items.length > 0);
  return (
    <div data-testid={testId} className="flex flex-col gap-5">
      {groups.map((group) => (
        <section key={group.id} aria-labelledby={`${id}-${group.id}`}>
          <h3
            id={`${id}-${group.id}`}
            className={
              group.id === 'risky'
                ? 'text-label text-warn-text'
                : 'text-label text-text-muted'
            }
          >
            {group.label}
          </h3>
          <ul>
            {group.items.map((change) => (
              <ChangeItem
                key={change.path}
                change={change}
                replaced={replacedPaths.includes(change.path)}
              />
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}
