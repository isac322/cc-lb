import { ChevronRight } from 'lucide-react';
import { useState } from 'react';
import {
  type ConfigEditorResponse,
  type ConfigHistoryItem,
  isPermissionDenied,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  configPathToString,
  getConfigValue,
  HIDDEN_URL_MARKER,
} from '../../lib/configEditorModel';
import { useConfigHistory, useConfigVersion } from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { LoadFailure } from '../ui/LoadFailure';
import { Button, Modal, Skeleton } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../ui/Table';
import { ChangeList } from './ChangeList';
import { NO_REPLACEMENTS, restoredFile, restoreVersion } from './draftStore';
import { PlaceGroup } from './PlaceHeading';
import { describeChange, listChanges, pathContains } from './settingRows';

const savedAt = (entry: ConfigHistoryItem) =>
  new Date(entry.saved_at_unix_secs * 1000);

/** What a saved version would change in the file, and the way back to it. */
function VersionDialog({
  entry,
  open,
  data,
  hasDraft,
  busy,
  onClose,
  onRestored,
}: {
  entry: ConfigHistoryItem;
  open: boolean;
  data: ConfigEditorResponse;
  /** Changes of the draft would be lost. */
  hasDraft: boolean;
  /** The draft is being sent or written. */
  busy: boolean;
  onClose: () => void;
  onRestored: () => void;
}) {
  const canEdit = useOrdinaryPermission()('config:update');
  const version = useConfigVersion(entry.revision);
  const config = version.data?.config;
  const guard = useDirtyGuard({ dirty: open && hasDraft });
  useOverlayHistory(open, onClose);

  const result = config ? restoredFile(data.file_config, config) : null;
  const changes = result
    ? listChanges(data, result.value, NO_REPLACEMENTS)
    : [];
  const restored = new Set(changes.map((change) => change.path));
  const hidden = (result?.kept ?? []).map((path) => ({
    ...describeChange(data, data.file_config, configPathToString(path)),
    before: getConfigValue(result?.value, path),
    after: HIDDEN_URL_MARKER,
  }));
  const kept = [
    ...(config ? listChanges(data, config, NO_REPLACEMENTS) : []).filter(
      (change) =>
        !restored.has(change.path) &&
        // The hidden URLs inside say it more exactly.
        !hidden.some(({ path }) => pathContains(change.path, path)),
    ),
    ...hidden,
  ].map((change) => ({ ...change, risk: null, missing: false }));

  return (
    <>
      <Modal
        open={open}
        size="lg"
        opening="title"
        onOpenChange={(next) => {
          if (!next) onClose();
        }}
        title={`Revision ${entry.revision}`}
        description={
          <>
            Saved <RelativeTime ts={savedAt(entry)} />
          </>
        }
        footer={
          <>
            <Button onClick={onClose}>Close</Button>
            {config && canEdit && changes.length > 0 ? (
              <Button
                variant="primary"
                disabled={busy}
                onClick={() =>
                  guard.guardClose(() => {
                    restoreVersion(data, config);
                    onRestored();
                    onClose();
                  })
                }
              >
                Restore
              </Button>
            ) : null}
          </>
        }
      >
        {config ? (
          changes.length + kept.length > 0 ? (
            <ChangeList
              data-testid="config-version-changes"
              changes={changes}
              kept={kept}
            />
          ) : (
            <p className="text-body text-text-muted">Same as the config file</p>
          )
        ) : version.isError ? (
          <LoadFailure
            what="this version"
            error={version.error}
            retrying={version.isFetching}
            onRetry={() => void version.refetch()}
          />
        ) : (
          <div aria-busy="true" className="flex flex-col gap-4 py-2">
            <Skeleton className="h-4 w-48" />
            <Skeleton className="h-4 w-64" />
          </div>
        )}
      </Modal>
      <DirtyGuardDialog guard={guard} />
    </>
  );
}

export function SavedVersions({
  data,
  hasDraft,
  busy,
  onRestored,
}: {
  /** The latest file. Without it no version can be compared. */
  data: ConfigEditorResponse | undefined;
  hasDraft: boolean;
  busy: boolean;
  onRestored: () => void;
}) {
  const history = useConfigHistory();
  const entries = history.data?.entries ?? [];
  // Kept while the dialog closes.
  const [shown, setShown] = useState<ConfigHistoryItem | null>(null);
  const [open, setOpen] = useState(false);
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
              <TableHeadCell className="w-10">
                <span className="sr-only">Contents</span>
              </TableHeadCell>
            </tr>
          </TableHead>
          <tbody>
            {entries.map((entry) => {
              const opens = entry.has_config === true && data !== undefined;
              return (
                <TableRow
                  key={entry.revision}
                  onOpen={
                    opens
                      ? () => {
                          setShown(entry);
                          setOpen(true);
                        }
                      : undefined
                  }
                >
                  <TableCell>
                    <RelativeTime ts={savedAt(entry)} />
                  </TableCell>
                  <TableCell className="text-right text-text-muted tabular-nums">
                    {entry.revision}
                  </TableCell>
                  <TableCell className="text-text-faint">
                    {opens ? (
                      <ChevronRight
                        aria-hidden="true"
                        strokeWidth={1.75}
                        className="size-4"
                      />
                    ) : null}
                  </TableCell>
                </TableRow>
              );
            })}
          </tbody>
        </Table>
      ) : history.isError ? null : (
        <p className="text-body text-text-muted">
          Nothing saved from this console yet.
        </p>
      )}
      {shown && data ? (
        <VersionDialog
          key={shown.revision}
          entry={shown}
          open={open}
          data={data}
          hasDraft={hasDraft}
          busy={busy}
          onClose={() => setOpen(false)}
          onRestored={onRestored}
        />
      ) : null}
    </PlaceGroup>
  );
}
