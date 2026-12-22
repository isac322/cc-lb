import { Button as SdkButton } from '@ui-sdk/react/button';
import { ChevronRight } from 'lucide-react';
import { type ReactNode, useId } from 'react';
import { useOrdinaryPermission } from '../../lib/authSession';
import { getConfigValue } from '../../lib/configEditorModel';
import { cx, Notice, Skeleton } from '../ui/primitives';
import { AdminProviders } from './AdminProviders';
import { PlaceGroup, PlaceHeading } from './PlaceHeading';
import { SettingRowView } from './SettingRowView';
import { useSettings } from './SettingsContext';
import {
  overrideForPath,
  pathContains,
  type SettingChange,
  type SettingGroup,
} from './settingRows';

function plural(count: number, one: string, many: string): string {
  return `${count} ${count === 1 ? one : many}`;
}

function QuietGroup({
  group,
  open,
  onToggle,
  children,
}: {
  group: SettingGroup;
  open: boolean;
  onToggle: (open: boolean) => void;
  children: ReactNode;
}) {
  const { data } = useSettings();
  const id = useId();
  const set = group.rows.filter((row) => {
    const value = getConfigValue(data.file_config, row.path);
    return value !== undefined && value !== null;
  }).length;
  const total = plural(group.rows.length, 'setting', 'settings');
  const summary =
    set === 0 ? `${total}, all default` : `${total}, ${set} set in the file`;
  return (
    <section aria-labelledby={`${id}-title`} className="pb-10 last:pb-0">
      <h3>
        <SdkButton
          type="button"
          aria-expanded={open}
          aria-controls={open ? `${id}-rows` : undefined}
          className="flex min-h-12 w-full items-center gap-2 rounded-xs border-y border-subtle py-2 text-left hover:bg-overlay-2 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          onClick={() => onToggle(!open)}
        >
          <ChevronRight
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'size-4 shrink-0 text-text-faint transition-transform motion-reduce:transition-none',
              open && 'rotate-90',
            )}
          />
          <span className="flex min-w-0 flex-wrap items-baseline gap-x-3">
            <span id={`${id}-title`} className="text-title-card text-text">
              {group.label}
            </span>
            <span className="text-body-sm font-normal text-text-faint">
              {summary}
            </span>
          </span>
        </SdkButton>
      </h3>
      {open ? (
        <div id={`${id}-rows`}>
          {group.description ? (
            <p className="max-w-[75ch] border-b border-subtle py-3 text-body-sm text-text-muted">
              {group.description}
            </p>
          ) : null}
          {children}
        </div>
      ) : null}
    </section>
  );
}

/** One place of the config file: its groups of rows. */
export function ConfigPlace({
  title,
  groups,
  changes,
  openGroups,
  onToggleGroup,
}: {
  title: string;
  groups: readonly SettingGroup[];
  changes: readonly SettingChange[];
  openGroups: Readonly<Record<string, boolean>>;
  onToggleGroup: (id: string, open: boolean) => void;
}) {
  const { data, issues, form } = useSettings();
  const canEdit = useOrdinaryPermission()('config:update');
  const rows = groups.flatMap((group) => group.rows);
  const errors = issues.filter(
    (issue) =>
      issue.severity === 'error' &&
      rows.some((row) => pathContains(row.path, issue.path)),
  ).length;
  const overridden = rows.filter((row) =>
    overrideForPath(data.overrides, row.path),
  ).length;
  const summary = [
    changes.length > 0 ? `${changes.length} changed` : null,
    overridden > 0 ? `${overridden} set outside the file` : null,
  ].filter((part) => part !== null);
  return (
    <>
      <PlaceHeading
        title={title}
        description={
          <>
            Read at startup. Changes apply after cc-lb restarts.
            {summary.length > 0 ? ` ${summary.join(', ')}.` : null}
            {errors > 0 ? (
              <span className="text-danger-text">
                {` ${plural(errors, 'error', 'errors')}.`}
              </span>
            ) : null}
          </>
        }
      >
        {canEdit ? null : (
          <p className="max-w-[75ch] text-body text-text-muted">
            You can read these settings. Changing them needs the permission to
            update the config.
          </p>
        )}
      </PlaceHeading>
      {groups.length === 0 ? (
        <p className="text-body text-text-muted">
          No settings in this section match the current configuration.
        </p>
      ) : null}
      {groups.map((group) => {
        const list = (
          <div className="border-t border-subtle">
            {group.rows.map((row) =>
              row.kind === 'providers' ? (
                <AdminProviders key={row.path} />
              ) : (
                <SettingRowView key={row.path} row={row} />
              ),
            )}
          </div>
        );
        const touched = group.rows.some(
          (row) =>
            changes.some((change) => pathContains(row.path, change.path)) ||
            issues.some((issue) => pathContains(row.path, issue.path)),
        );
        if (group.quiet && !form)
          return (
            <QuietGroup
              key={group.id}
              group={group}
              open={openGroups[group.id] ?? touched}
              onToggle={(open) => onToggleGroup(group.id, open)}
            >
              <div className="-mt-px">{list}</div>
            </QuietGroup>
          );
        return (
          <PlaceGroup
            key={group.id}
            title={group.label}
            description={group.description}
          >
            {group.rows[0]?.kind === 'providers' ? <AdminProviders /> : list}
          </PlaceGroup>
        );
      })}
    </>
  );
}

const SKELETON_WIDTHS = [
  ['w-32', 'w-44'],
  ['w-28', 'w-32'],
  ['w-36', 'w-28'],
  ['w-40', 'w-36'],
  ['w-24', 'w-24'],
  ['w-44', 'w-20'],
  ['w-32', 'w-24'],
] as const;

export function ConfigPlaceSkeleton({ title }: { title: string }) {
  return (
    <>
      <PlaceHeading
        title={title}
        description="Read at startup. Changes apply after cc-lb restarts."
      />
      <div
        data-testid="config-editor-skeleton"
        aria-busy="true"
        className="border-t border-subtle @container"
      >
        <span className="sr-only">Loading settings</span>
        {SKELETON_WIDTHS.map(([label, value]) => (
          <div
            key={label + value}
            className="grid min-h-12 grid-cols-1 items-center gap-1 border-b border-subtle py-2.5 @xl:grid-cols-[15rem_1fr] @xl:gap-4"
          >
            <Skeleton className={cx('h-4', label)} />
            <Skeleton className={cx('h-4', value)} />
          </div>
        ))}
      </div>
    </>
  );
}

export function ConfigUnavailable({
  title,
  action,
}: {
  title: string;
  action: ReactNode;
}) {
  return (
    <>
      <PlaceHeading
        title={title}
        description="Read at startup. Changes apply after cc-lb restarts."
      />
      <Notice
        tone="danger"
        title="The settings could not be loaded"
        action={action}
      >
        cc-lb keeps running with its current configuration.
      </Notice>
    </>
  );
}
