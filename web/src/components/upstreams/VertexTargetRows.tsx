import { Input } from '@ui-sdk/react/input';
import { type ReactNode, useState } from 'react';
import type { Upstream } from '../../lib/api';
import {
  isStaleRevision,
  reportFailure,
  serverSentence,
} from '../../lib/errors';
import {
  type UpdateUpstreamRequest,
  useUpdateUpstream,
} from '../../lib/queries';
import {
  formatLocationList,
  parseLocationList,
} from '../../lib/vertexLocations';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { ValueRow } from '../kit/ValueRow';
import { Button, Field, INPUT_CLASS } from '../ui/primitives';
import { useSingleFlight } from './connect/saving';
import {
  FallbackLocationsField,
  fallbackLocationsWords,
} from './FallbackLocations';
import { STALE_EDITOR_MESSAGE } from './staleRevision';
import { useUndoUpstream } from './undoUpstream';

type Target = Pick<
  UpdateUpstreamRequest,
  'project_id' | 'location' | 'fallback_locations'
>;

/** The form of one row: it saves only what changed and offers Undo. */
function TargetEditor({
  upstream,
  subject,
  change,
  invalid,
  onClose,
  children,
}: {
  upstream: Upstream;
  /** What is edited, as a toast begins with it. */
  subject: string;
  /** The changed values with the ones they replace; null while nothing did. */
  change: { next: Target; previous: Target } | null;
  invalid: boolean;
  onClose: () => void;
  children: (saving: boolean) => ReactNode;
}) {
  const update = useUpdateUpstream({ inlineError: true });
  const once = useSingleFlight();
  const undoUpstream = useUndoUpstream();
  // A newer save by someone else must be refused, not overwritten.
  const [openedRevision] = useState(upstream.spec_revision);
  const guard = useDirtyGuard({
    dirty: change !== null,
    onDiscard: onClose,
    searchKeys: ['selectedId', 'view'],
  });

  const save = async () => {
    if (change === null || invalid) return;
    const { next, previous } = change;
    try {
      const saved = await update.mutateAsync({
        id: upstream.id,
        spec_revision: openedRevision,
        body: next,
      });
      undoToast({
        key: `upstream:${upstream.id}:vertex-target`,
        message: `${subject} for ${upstream.name} changed`,
        onUndo: () => {
          undoUpstream(
            saved,
            ({ vertex }) =>
              vertex?.project_id === saved.vertex?.project_id &&
              vertex?.location === saved.vertex?.location &&
              formatLocationList(vertex?.fallback_locations) ===
                formatLocationList(saved.vertex?.fallback_locations),
            (spec_revision) =>
              update.mutateAsync({
                id: upstream.id,
                spec_revision,
                body: previous,
              }),
          ).catch((error: unknown) =>
            reportFailure(
              `${subject} for ${upstream.name} not changed back`,
              error,
            ),
          );
        },
      });
      onClose();
    } catch {
      // Shown below the fields.
    }
  };

  return (
    <form
      noValidate
      className="flex max-w-form flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        void once(save);
      }}
      onKeyDown={(event) => {
        if (
          event.key !== 'Escape' ||
          !event.currentTarget.contains(event.target as Node)
        ) {
          return;
        }
        event.stopPropagation();
        if (!update.isPending) guard.guardClose(onClose);
      }}
    >
      {children(update.isPending)}
      {update.error ? (
        <p role="alert" className="text-body-sm text-danger-text">
          {isStaleRevision(update.error)
            ? STALE_EDITOR_MESSAGE
            : (serverSentence(update.error) ?? `${subject} not changed.`)}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="submit"
          variant="primary"
          loading={update.isPending}
          disabled={change === null || invalid}
        >
          Save
        </Button>
        <Button disabled={update.isPending} onClick={onClose}>
          Cancel
        </Button>
      </div>
      <DirtyGuardDialog
        guard={guard}
        subject={`${subject.toLowerCase()} for ${upstream.name}`}
      />
    </form>
  );
}

function LocationEditor({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  const [opened] = useState({
    project_id: upstream.vertex?.project_id ?? '',
    location: upstream.vertex?.location ?? 'global',
  });
  const [project, setProject] = useState(opened.project_id);
  const [location, setLocation] = useState(opened.location);
  const next = {
    project_id: project.trim(),
    location: location.trim() || 'global',
  };
  const projectChanged = next.project_id !== opened.project_id;
  const locationChanged = next.location !== opened.location;
  const pick = (from: typeof next): Target => ({
    ...(projectChanged ? { project_id: from.project_id } : {}),
    ...(locationChanged ? { location: from.location } : {}),
  });
  return (
    <TargetEditor
      upstream={upstream}
      subject="Project and location"
      change={
        projectChanged || locationChanged
          ? { next: pick(next), previous: pick(opened) }
          : null
      }
      invalid={next.project_id === ''}
      onClose={onClose}
    >
      {(saving) => (
        <>
          <Field label="Location">
            <Input
              className={INPUT_CLASS}
              value={location}
              placeholder="global"
              spellCheck={false}
              readOnly={saving}
              onChange={(event) => setLocation(event.target.value)}
            />
          </Field>
          <Field
            required
            label="Project ID"
            error={
              projectChanged && next.project_id === ''
                ? 'Enter a project ID.'
                : undefined
            }
          >
            <Input
              className={INPUT_CLASS}
              value={project}
              spellCheck={false}
              readOnly={saving}
              onChange={(event) => setProject(event.target.value)}
            />
          </Field>
        </>
      )}
    </TargetEditor>
  );
}

/** Where a Vertex upstream runs; its project is edited along with it. */
export function VertexLocationRow({
  upstream,
  note,
  canEdit,
}: {
  upstream: Upstream;
  note?: ReactNode;
  canEdit: boolean;
}) {
  const [editing, setEditing] = useState(false);
  return (
    <ValueRow
      label="Location"
      editLabel="Edit project and location"
      value={upstream.vertex?.location ?? 'global'}
      note={editing ? undefined : note}
      onEdit={canEdit ? () => setEditing(true) : undefined}
      editor={
        editing && canEdit ? (
          <LocationEditor
            upstream={upstream}
            onClose={() => setEditing(false)}
          />
        ) : undefined
      }
    />
  );
}

function FallbackEditor({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  const [opened] = useState(() =>
    formatLocationList(upstream.vertex?.fallback_locations),
  );
  const [text, setText] = useState(opened);
  const next = parseLocationList(text);
  return (
    <TargetEditor
      upstream={upstream}
      subject="Fallback locations"
      change={
        formatLocationList(next) === opened
          ? null
          : {
              next: { fallback_locations: next },
              previous: { fallback_locations: parseLocationList(opened) },
            }
      }
      invalid={false}
      onClose={onClose}
    >
      {(saving) => (
        <FallbackLocationsField
          value={text}
          onChange={setText}
          customBaseUrl={Boolean(upstream.base_url)}
          readOnly={saving}
        />
      )}
    </TargetEditor>
  );
}

export function FallbackLocationsRow({
  upstream,
  canEdit,
}: {
  upstream: Upstream;
  canEdit: boolean;
}) {
  const [editing, setEditing] = useState(false);
  const words = fallbackLocationsWords(upstream);
  if (!words) return null;
  return (
    <ValueRow
      label="Fallback locations"
      editLabel="Edit fallback locations"
      value={words.value}
      note={editing ? undefined : words.note}
      onEdit={canEdit ? () => setEditing(true) : undefined}
      editor={
        editing && canEdit ? (
          <FallbackEditor
            upstream={upstream}
            onClose={() => setEditing(false)}
          />
        ) : undefined
      }
    />
  );
}
