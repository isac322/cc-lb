import { Link } from '@tanstack/react-router';
import { Download } from 'lucide-react';
import { useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type ConfigEditorResponse,
  downloadJson,
  isPermissionDenied,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useConfigHistory } from '../../lib/queries';
import { ValueRow } from '../kit/ValueRow';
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
import type { SettingsDraft } from './draftStore';
import { PlaceGroup, PlaceHeading } from './PlaceHeading';
import { ConfigKey, INLINE_LINK_CLASS } from './SettingRowView';
import type { SettingsSave } from './useSettingsSave';

function ConfigFile({
  data,
  draft,
  changeCount,
  save,
}: {
  data: ConfigEditorResponse;
  draft: SettingsDraft;
  changeCount: number;
  save: SettingsSave;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('config:update');
  const canExport = can('config:export');
  const { file } = data;
  const readOnly = file.mode === 'read_only';
  const busy = save.stage !== null;
  return (
    <PlaceGroup
      title="Config file"
      action={
        canEdit ? (
          <div className="flex flex-wrap gap-2">
            <Button
              disabled={busy}
              loading={save.stage === 'check'}
              onClick={save.checkOnly}
            >
              Validate
            </Button>
            {canExport ? (
              <Button
                disabled={busy}
                loading={save.stage === 'download'}
                iconLeft={<Download aria-hidden="true" strokeWidth={1.75} />}
                onClick={save.download}
              >
                Download TOML
              </Button>
            ) : null}
          </div>
        ) : null
      }
    >
      <div className="border-t border-subtle">
        <ValueRow
          label="Path"
          value={
            <span className="font-normal">
              <ConfigKey path={file.path} />
            </span>
          }
          editLabel="Edit path"
        />
        <ValueRow
          label="Saving from here"
          value={
            readOnly
              ? file.exists
                ? 'Not possible, read-only'
                : 'Not possible, the file is missing'
              : file.exists
                ? 'Replaces the file'
                : 'Creates the file'
          }
          note={
            readOnly
              ? (file.reason ??
                'cc-lb cannot replace this file. Download the TOML and apply it where the file is managed.')
              : null
          }
          editLabel="Edit saving"
        />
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
              {draft.savedAtUnixSecs ? (
                <>
                  , saved{' '}
                  <RelativeTime ts={new Date(draft.savedAtUnixSecs * 1000)} />
                </>
              ) : null}
            </span>
          }
          editLabel="Edit draft"
        />
      </div>
    </PlaceGroup>
  );
}

function SavedVersions() {
  const history = useConfigHistory();
  const entries = history.data?.entries ?? [];
  if (isPermissionDenied(history.error)) return null;
  return (
    <PlaceGroup
      title="Saved versions"
      description={
        <>
          The last 20 times the config file was saved from this console.{' '}
          <Link to="/audit" className={INLINE_LINK_CLASS}>
            Audit
          </Link>{' '}
          shows who saved it.
        </>
      }
    >
      {history.isError ? (
        <Notice
          tone="danger"
          className="mb-3"
          title="The saved versions could not be loaded"
          action={
            <Button
              loading={history.isFetching}
              onClick={() => void history.refetch()}
            >
              Retry
            </Button>
          }
        >
          A due restart may not be shown until this works.
        </Notice>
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
      description="Upstreams, principals, plugins and their order as one JSON file. It is not a database backup: request history is not in it."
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
  save,
  configError,
}: {
  data: ConfigEditorResponse | undefined;
  draft: SettingsDraft | null;
  changeCount: number;
  save: SettingsSave;
  configError: unknown;
}) {
  const canExportResources = useOrdinaryPermission()('resources:export');
  return (
    <>
      <PlaceHeading
        title="History and backup"
        description="The config file, its saved versions, and an export of what is set up in this console."
      />
      {data && draft ? (
        <ConfigFile
          data={data}
          draft={draft}
          changeCount={changeCount}
          save={save}
        />
      ) : isPermissionDenied(configError) ? (
        canExportResources ? null : (
          <PermissionState headingLevel={3} />
        )
      ) : null}
      <SavedVersions />
      {canExportResources ? <ExportConfiguration /> : null}
    </>
  );
}
