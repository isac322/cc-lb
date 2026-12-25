import { Download } from 'lucide-react';
import { useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type ConfigEditorResponse,
  type ConfigValidationReport,
  downloadJson,
  isPermissionDenied,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useConfigHistory } from '../../lib/queries';
import { ValueRow } from '../kit/ValueRow';
import { LoadFailure } from '../ui/LoadFailure';
import { PermissionState } from '../ui/PermissionState';
import { Button, Notice, Skeleton } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../ui/Table';
import type { SettingsDraft } from './draftState';
import { isLocallyEdited } from './draftStore';
import { PlaceGroup, PlaceHeading } from './PlaceHeading';
import { ConfigKey } from './SettingRowView';
import { reportIssues, reportIsValid } from './settingRows';
import type { SettingsSave } from './useSettingsSave';

function ConfigFile({
  data,
  draft,
  changeCount,
  validation,
  save,
}: {
  data: ConfigEditorResponse;
  draft: SettingsDraft;
  changeCount: number;
  /** Result of the check of exactly this draft, if it was checked. */
  validation: ConfigValidationReport | null;
  save: SettingsSave;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('config:update');
  const canExport = can('config:export');
  const { file } = data;
  const readOnly = file.mode === 'read_only';
  const busy = save.stage !== null;
  // The pressed button shows the work, which has several steps.
  const [pressed, setPressed] = useState<'validate' | 'download' | null>(null);
  const reasonId = useId();
  // The server hands out only a draft it has stored and checked.
  const blocked =
    canEdit || !canExport
      ? null
      : data.draft === null
        ? 'There is no saved draft to download. An administrator has to save and validate one first.'
        : validation?.file.valid
          ? null
          : 'An administrator has to validate this draft first.';
  const checkErrors = reportIssues(validation).filter(
    (issue) => issue.severity === 'error',
  ).length;
  return (
    <PlaceGroup
      title="Config file"
      action={
        canEdit || canExport ? (
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            {canEdit ? (
              <Button
                disabled={busy && pressed !== 'validate'}
                loading={busy && pressed === 'validate'}
                onClick={() => {
                  setPressed('validate');
                  save.checkOnly();
                }}
              >
                {isLocallyEdited(draft)
                  ? 'Save draft and validate'
                  : 'Validate'}
              </Button>
            ) : null}
            {canExport ? (
              <Button
                disabled={(busy && pressed !== 'download') || blocked !== null}
                loading={busy && pressed === 'download'}
                aria-describedby={blocked ? reasonId : undefined}
                iconLeft={<Download aria-hidden="true" strokeWidth={1.75} />}
                onClick={() => {
                  setPressed('download');
                  if (canEdit) save.download();
                  else save.downloadStored();
                }}
              >
                Download TOML
              </Button>
            ) : null}
          </div>
        ) : null
      }
    >
      {blocked ? (
        <p id={reasonId} className="pb-3 text-body-sm text-text-muted">
          {blocked}
        </p>
      ) : null}
      {save.problem && changeCount === 0 && !canEdit ? (
        <Notice
          tone="danger"
          className="mb-3"
          title="The TOML could not be downloaded"
        >
          {save.problem.message}
        </Notice>
      ) : null}
      <div className="border-t border-subtle">
        <ValueRow
          label="Path"
          value={
            <span className="font-normal">
              <ConfigKey path={file.path} />
            </span>
          }
        />
        {readOnly ? (
          <ValueRow
            label="Saving from here"
            value={
              file.exists
                ? 'Not possible, read-only'
                : 'Not possible, the file is missing'
            }
            note={
              file.reason ??
              'cc-lb cannot replace this file. Download the TOML and apply it where the file is managed.'
            }
          />
        ) : null}
        {changeCount > 0 || validation ? (
          <ValueRow
            label="Draft"
            value={
              changeCount > 0
                ? `${changeCount} ${changeCount === 1 ? 'change' : 'changes'}`
                : 'No changes'
            }
            note={
              <span className="tabular-nums">
                revision {draft.revision}
                {validation ? (
                  reportIsValid(validation) ? (
                    <span className="text-text-muted">, checked, valid</span>
                  ) : (
                    <span className="text-danger-text">
                      {`, checked, ${checkErrors} ${checkErrors === 1 ? 'error' : 'errors'}`}
                    </span>
                  )
                ) : null}
                {draft.savedAtUnixSecs ? (
                  <>
                    , saved{' '}
                    <RelativeTime ts={new Date(draft.savedAtUnixSecs * 1000)} />
                  </>
                ) : null}
              </span>
            }
          />
        ) : null}
      </div>
    </PlaceGroup>
  );
}

function SavedVersions() {
  const history = useConfigHistory();
  const entries = history.data?.entries ?? [];
  if (isPermissionDenied(history.error)) return null;
  return (
    <PlaceGroup title="Saved versions">
      {history.isError ? (
        <LoadFailure
          className="mb-3"
          what="the saved versions"
          stale={history.data !== undefined}
          error={history.error}
          retrying={history.isFetching}
          onRetry={() => void history.refetch()}
        />
      ) : null}
      {history.isPending ? (
        <div aria-busy="true" className="flex flex-col gap-4 py-2">
          <Skeleton className="h-4 w-48" />
          <Skeleton className="h-4 w-44" />
        </div>
      ) : entries.length > 0 ? (
        <Table data-testid="config-history">
          <TableHead sticky={false}>
            <tr>
              <TableHeadCell>Saved</TableHeadCell>
              <TableHeadCell numeric>Revision</TableHeadCell>
            </tr>
          </TableHead>
          <tbody>
            {entries.map((entry) => (
              <TableRow key={entry.revision}>
                <TableCell>
                  <RelativeTime
                    ts={new Date(entry.saved_at_unix_secs * 1000)}
                  />
                </TableCell>
                <TableCell className="text-right text-text-muted tabular-nums">
                  {entry.revision}
                </TableCell>
              </TableRow>
            ))}
          </tbody>
        </Table>
      ) : history.isError ? null : (
        <p className="text-body text-text-muted">
          Nothing saved from this console yet.
        </p>
      )}
    </PlaceGroup>
  );
}

function ExportConfiguration() {
  const [pending, setPending] = useState(false);
  // Rejects a second press that lands before the button renders as busy.
  const lock = useRef(false);
  const download = async () => {
    if (lock.current) return;
    lock.current = true;
    setPending(true);
    try {
      await downloadJson(
        '/admin/v1/export',
        `cc-lb-database-resources-${new Date().toISOString().slice(0, 16)}.json`,
      );
      toast.success('Configuration exported');
    } catch (error) {
      toast.error(
        `The export failed: ${error instanceof Error ? error.message : String(error)}`,
      );
    } finally {
      lock.current = false;
      setPending(false);
    }
  };
  return (
    <PlaceGroup
      title="Export"
      description="Not a database backup: request history is not in it."
      action={
        <Button
          loading={pending}
          iconLeft={<Download aria-hidden="true" strokeWidth={1.75} />}
          onClick={() => void download()}
        >
          Export as JSON
        </Button>
      }
    >
      {null}
    </PlaceGroup>
  );
}

export function HistoryBackup({
  data,
  draft,
  changeCount,
  validation,
  save,
  configError,
  retrying,
  onRetry,
}: {
  data: ConfigEditorResponse | undefined;
  draft: SettingsDraft | null;
  changeCount: number;
  /** Result of the check of exactly this draft, if it was checked. */
  validation: ConfigValidationReport | null;
  save: SettingsSave;
  configError: unknown;
  retrying: boolean;
  onRetry: () => void;
}) {
  const canExportResources = useOrdinaryPermission()('resources:export');
  return (
    <>
      <PlaceHeading title="History and backup" />
      {data && draft ? (
        <ConfigFile
          data={data}
          draft={draft}
          changeCount={changeCount}
          validation={validation}
          save={save}
        />
      ) : isPermissionDenied(configError) ? (
        canExportResources ? null : (
          <PermissionState headingLevel={3} />
        )
      ) : configError ? (
        <PlaceGroup title="Config file">
          <LoadFailure
            what="the settings"
            error={configError}
            retrying={retrying}
            onRetry={onRetry}
          />
        </PlaceGroup>
      ) : null}
      <SavedVersions />
      {canExportResources ? <ExportConfiguration /> : null}
    </>
  );
}
