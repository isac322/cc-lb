import { Button as SdkButton } from '@ui-sdk/react/button';
import { type Ref, useEffect, useRef } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../lib/authSession';
import { copyText } from '../../lib/copyText';
import { OverflowMenu, type OverflowMenuItem } from '../kit/OverflowMenu';
import { Button } from '../ui/primitives';
import { currentDraft } from './draftState';
import type { SaveStage, SettingsSave } from './useSettingsSave';

const STAGE_TEXT: Record<SaveStage, string> = {
  draft: 'Saving the draft…',
  check: 'Checking the settings…',
  write: 'Writing the config file…',
  download: 'Preparing the TOML…',
  discard: 'Discarding the draft…',
};

const FAILED_TEXT: Record<SaveStage, string> = {
  draft: 'The draft could not be saved.',
  check: 'The draft is saved, but the check did not run.',
  write: 'The draft is checked, but the config file was not written.',
  download: 'The draft is checked, but the TOML was not downloaded.',
  discard: 'Discarded here, but the draft on the server could not be removed.',
};

/** Follows the page while the draft differs from the config file. */
export function SaveBar({
  save,
  count,
  errorCount,
  writable,
  behind,
  storedOnServer,
  onLoadLatest,
  onDiscarded,
  onGone,
  onShowError,
  compact,
  ref,
}: {
  save: SettingsSave;
  count: number;
  errorCount: number;
  writable: boolean;
  /** Another session saved a newer version. */
  behind: boolean;
  storedOnServer: boolean;
  onLoadLatest: () => void;
  onDiscarded: () => void;
  /** The bar went away with the button that had the focus. */
  onGone: () => void;
  /** Goes to the first error that belongs to a setting. */
  onShowError?: () => void;
  /** Very large text: one action, the rest in the menu. */
  compact: boolean;
  ref?: Ref<HTMLElement>;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('config:update');
  const canExport = can('config:export');
  const { stage } = save;
  // A newer version explains the failure.
  const problem = behind ? null : save.problem;
  const shown = count > 0 || problem !== null || stage !== null;
  const wasShown = useRef(shown);
  useEffect(() => {
    if (wasShown.current && !shown && document.activeElement === document.body)
      onGone();
    wasShown.current = shown;
  }, [shown, onGone]);
  if (!shown) return null;
  const busy = stage !== null;
  const starting = stage === 'draft' || stage === 'check';
  const waitReason = behind ? 'Load the latest version first' : undefined;
  const exportReason = canExport
    ? waitReason
    : 'You need permission to export the config';
  const discard = () => {
    save.discard(count, !behind);
    onDiscarded();
  };
  const items: OverflowMenuItem[] = [
    {
      id: 'draft',
      label: 'Save draft only',
      description: 'The config file stays as it is.',
      disabledReason: waitReason,
      onSelect: save.saveDraftOnly,
    },
    {
      id: 'validate',
      label: 'Save draft and validate',
      disabledReason: waitReason,
      onSelect: save.checkOnly,
    },
    {
      id: 'download',
      label: 'Download TOML',
      disabledReason: exportReason,
      onSelect: save.download,
    },
    {
      id: 'copy',
      label: 'Copy draft as JSON',
      onSelect: () => {
        const state = currentDraft();
        if (!state) return;
        void copyText(JSON.stringify(state.value, null, 2)).then((ok) => {
          if (ok) toast.success('Draft copied as JSON');
          else toast.error('The draft could not be copied');
        });
      },
    },
    ...(compact && count > 0 && !busy
      ? [
          {
            id: 'discard',
            label: 'Discard changes',
            tone: 'danger' as const,
            onSelect: discard,
          },
        ]
      : []),
  ];
  const status = stage
    ? STAGE_TEXT[stage]
    : problem
      ? null
      : behind
        ? 'someone saved a newer version'
        : !canEdit
          ? 'saved as a draft by an administrator'
          : !writable
            ? 'This file is managed outside cc-lb. Apply the downloaded TOML there.'
            : storedOnServer
              ? 'draft, not in the config file'
              : 'not saved yet';
  return (
    <section
      ref={ref}
      aria-label="Unsaved settings"
      data-testid="settings-save-bar"
      className="shell-sticky sticky bottom-[calc(var(--shell-bottom,0px)+var(--shell-inset,0px))] z-20 mt-7 max-w-narrow bg-bg pb-3 @2xl:ml-[13.875rem] @4xl:ml-[14.625rem]"
    >
      <div
        data-toast-clear=""
        className="surface-overlay flex flex-col gap-x-4 gap-y-2 rounded-md px-4 py-3 @xl:flex-row @xl:items-center"
      >
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 text-body text-text-muted">
          <div role="status" className="min-w-0">
            {count > 0 ? (
              <>
                <span className="mr-2 font-medium text-text tabular-nums">
                  {count} {count === 1 ? 'change' : 'changes'}
                </span>{' '}
              </>
            ) : null}
            {status ? (
              <span
                className={compact && !stage && !behind ? 'sr-only' : undefined}
              >
                {status}
              </span>
            ) : null}
            {problem && !stage ? (
              <span className="text-danger-text">
                {FAILED_TEXT[problem.stage]} {problem.message}
              </span>
            ) : null}
          </div>
          {errorCount > 0 && !stage && !problem ? (
            <SdkButton
              type="button"
              className="relative rounded-xs font-medium text-danger-text underline underline-offset-2 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 touch-target"
              onClick={onShowError}
            >
              {errorCount} {errorCount === 1 ? 'error' : 'errors'}
              <span className="sr-only">
                {errorCount === 1 ? ', show it' : ', show the first'}
              </span>
            </SdkButton>
          ) : null}
        </div>
        {canEdit ? (
          <div className="flex items-center gap-2">
            <OverflowMenu label="More ways to save" items={items} />
            {count > 0 ? (
              <>
                {compact ? null : (
                  <Button variant="ghost" disabled={busy} onClick={discard}>
                    Discard
                  </Button>
                )}
                <Button
                  variant="primary"
                  className="h-auto min-h-8 min-w-0 whitespace-normal py-1 @max-xl:flex-1"
                  loading={starting}
                  disabled={
                    (busy && !starting) || (!behind && !writable && !canExport)
                  }
                  title={
                    !behind && !writable && !canExport
                      ? exportReason
                      : undefined
                  }
                  onClick={(event) => {
                    if (behind) onLoadLatest();
                    // The second press of a double click on "Load latest".
                    else if (event.detail < 2) save.review();
                  }}
                >
                  {behind
                    ? compact
                      ? 'Load latest'
                      : 'Load latest and keep my changes'
                    : compact
                      ? 'Review'
                      : writable
                        ? 'Review and save'
                        : 'Review and download'}
                </Button>
              </>
            ) : problem?.stage === 'discard' ? (
              <Button onClick={save.saveDraftOnly}>Try again</Button>
            ) : null}
          </div>
        ) : null}
      </div>
    </section>
  );
}
