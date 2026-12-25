import { ArrowRight } from 'lucide-react';
import { useId, useState } from 'react';
import type { ConfigFileInfo } from '../../lib/api';
import { useLocale } from '../../lib/locale';
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { CheckboxInput } from '../ui/NativeControls';
import {
  Button,
  type DialogFinalFocusOption,
  Modal,
  Notice,
} from '../ui/primitives';
import { describeProviders } from './AdminProviders';
import { IssueList, type ListedIssue } from './IssueList';
import { ConfigKey, Risk } from './SettingRowView';
import {
  ADMIN_PROVIDERS_PATH,
  CONFIG_PLACES,
  formatSetting,
  overrideSource,
  type SettingChange,
} from './settingRows';
import type { SaveProblem, SettingsSave } from './useSettingsSave';

function sideText(
  change: SettingChange,
  side: 'before' | 'after',
  replaced: boolean,
  locale: string,
): string {
  const value = change[side];
  if (change.secret) {
    if (side === 'after' && replaced) return 'New value, not shown';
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

/** The last look before the file changes. Errors stop here. */
export function ReviewDialog({
  save,
  changes,
  issues,
  replacedPaths,
  file,
  writable,
  valid,
  problem,
  onOpenSetting,
  finalFocus,
}: {
  save: SettingsSave;
  changes: readonly SettingChange[];
  issues: readonly ListedIssue[];
  replacedPaths: readonly string[];
  file: ConfigFileInfo;
  writable: boolean;
  valid: boolean;
  problem: SaveProblem | null;
  onOpenSetting: (path: string) => void;
  finalFocus: DialogFinalFocusOption;
}) {
  const [acknowledged, setAcknowledged] = useState(false);
  // A confirmation belongs to the changes it was given for.
  const [reviewed, setReviewed] = useState(save.reviewing);
  if (reviewed !== save.reviewing) {
    setReviewed(save.reviewing);
    setAcknowledged(false);
  }
  const checkId = useId();
  const reasonId = useId();
  const count = changes.length;
  const noun = count === 1 ? 'change' : 'changes';
  const errors = issues.filter((issue) => issue.severity === 'error');
  const signInChanges =
    save.lockoutRequired ||
    changes.some((change) => change.path === ADMIN_PROVIDERS_PATH);
  const needsTick = writable && signInChanges && !acknowledged;
  const busy = save.stage === 'write' || save.stage === 'download';
  useOverlayHistory(save.reviewing, () => {
    if (!busy) save.closeReview();
  });
  const reason = !valid
    ? 'Fix the errors first'
    : needsTick
      ? 'Tick the box to continue'
      : null;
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
  ].filter((group) => group.items.length > 0);
  return (
    <Modal
      open={save.reviewing}
      size="lg"
      preventDismiss={busy}
      finalFocus={finalFocus}
      onOpenChange={(open) => {
        if (!open) save.closeReview();
      }}
      title={count === 0 ? 'Review the config file' : `Review ${count} ${noun}`}
      description={
        valid || count === 0
          ? undefined
          : 'Nothing is saved to the file until the errors are fixed.'
      }
      footer={
        count === 0 ? (
          <Button onClick={save.closeReview}>Close</Button>
        ) : (
          <>
            {reason ? (
              <p
                id={reasonId}
                className="mr-auto self-center text-caption text-text-faint"
              >
                {reason}
              </p>
            ) : null}
            <Button disabled={busy} onClick={save.closeReview}>
              Keep editing
            </Button>
            {writable ? (
              <Button
                variant={signInChanges ? 'danger-solid' : 'primary'}
                disabled={reason !== null}
                aria-describedby={reason ? reasonId : undefined}
                loading={busy}
                onClick={() => save.write(signInChanges && acknowledged, count)}
              >
                {signInChanges
                  ? 'Save and accept lockout risk'
                  : `Save ${count} ${noun}`}
              </Button>
            ) : (
              <Button
                variant="primary"
                disabled={reason !== null}
                aria-describedby={reason ? reasonId : undefined}
                loading={busy}
                onClick={save.download}
              >
                Download TOML
              </Button>
            )}
          </>
        )
      }
    >
      <div className="flex flex-col gap-6" data-testid="config-review">
        {problem ? (
          <Notice
            tone="danger"
            title={
              problem.stage === 'download'
                ? 'The TOML could not be downloaded'
                : 'The config file could not be saved'
            }
          >
            {problem.message
              ? `${problem.message}${/[.!?]$/.test(problem.message) ? '' : '.'} `
              : null}
            Your changes are kept.
          </Notice>
        ) : null}
        {issues.length > 0 ? (
          <section aria-label="Problems">
            <h3 className="pb-2 text-label text-text-muted">
              {errors.length > 0
                ? `${errors.length} ${errors.length === 1 ? 'error' : 'errors'} to fix`
                : `${issues.length} ${issues.length === 1 ? 'warning' : 'warnings'}`}
            </h3>
            <IssueList issues={issues} onOpen={onOpenSetting} />
          </section>
        ) : null}
        <div data-testid="config-review-list" className="flex flex-col gap-5">
          {groups.map((group) => (
            <section key={group.id} aria-labelledby={`${checkId}-${group.id}`}>
              <h3
                id={`${checkId}-${group.id}`}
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
        {count > 0 ? (
          <p className="max-w-[65ch] text-body-sm text-text-muted">
            {writable
              ? file.exists
                ? 'Comments and formatting in the file are lost. '
                : 'This creates the config file. '
              : 'This file is managed outside cc-lb. Apply the downloaded TOML there; comments and formatting are not kept. '}
            Applies after cc-lb restarts.{' '}
            <span className="block pt-1 text-text-faint">
              <ConfigKey path={file.path} />
            </span>
          </p>
        ) : null}
        {writable && signInChanges ? (
          <div className="flex flex-col gap-2">
            <Risk>
              Admin sign-in changes. A wrong type, name, token variable, domain
              or audience can lock you out after the restart.
            </Risk>
            <label
              htmlFor={checkId}
              className="flex min-h-11 cursor-pointer items-start gap-2.5 py-2.5 text-body text-text lg:min-h-0 lg:py-0"
            >
              <CheckboxInput
                id={checkId}
                data-testid="self-lockout-ack"
                className="mt-0.5 size-4 shrink-0 accent-accent"
                checked={acknowledged}
                disabled={busy}
                onChange={(event) =>
                  setAcknowledged(event.currentTarget.checked)
                }
              />
              <span>I confirmed another valid admin access path exists</span>
            </label>
          </div>
        ) : null}
      </div>
    </Modal>
  );
}
