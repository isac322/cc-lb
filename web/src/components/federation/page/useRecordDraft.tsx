import { useState } from 'react';
import { Button, Notice } from '../../ui/primitives';
import { mergeDraft, sameValue } from './drafts';
import { classifySaveError } from './errors';

type Problem<R> =
  | { kind: 'error'; message: string }
  | { kind: 'conflict'; latest: R }
  | { kind: 'merged'; fields: string[] };

/**
 * A draft of one record. When the record changed elsewhere, the typed values
 * stay and the user chooses to keep them on top of the latest version or to
 * drop them. `record` is null for something new.
 */
export function useRecordDraft<R, D extends object>({
  record,
  initial,
  toDraft,
  labels,
  noun,
  loadLatest,
}: {
  record: R | null;
  initial: D;
  toDraft: (record: R) => D;
  labels: Record<keyof D, string>;
  /** "rule" */
  noun: string;
  /** The current version, or null when it was deleted. */
  loadLatest: () => Promise<R | null>;
}) {
  const [base, setBase] = useState({ record, draft: initial });
  const [draft, setDraft] = useState(initial);
  const [problem, setProblem] = useState<Problem<R> | null>(null);

  const change = (patch: Partial<D>) =>
    setDraft((current) => ({ ...current, ...patch }));

  const fail = async (error: unknown) => {
    const { message, stale } = classifySaveError(
      error,
      `Could not save the ${noun}.`,
    );
    if (!stale || base.record === null) {
      setProblem({ kind: 'error', message });
      return;
    }
    try {
      const latest = await loadLatest();
      setProblem(
        latest === null
          ? {
              kind: 'error',
              message: `This ${noun} was deleted elsewhere, so it cannot be saved.`,
            }
          : { kind: 'conflict', latest },
      );
    } catch {
      setProblem({
        kind: 'error',
        message: `This ${noun} changed elsewhere and the latest version could not be loaded. Your changes are still here. Save again to retry.`,
      });
    }
  };

  const take = (latest: R, keepMine: boolean) => {
    const theirs = toDraft(latest);
    const merged = mergeDraft(base.draft, draft, theirs);
    setBase({ record: latest, draft: theirs });
    setDraft(keepMine ? merged.draft : theirs);
    setProblem(
      keepMine
        ? {
            kind: 'merged',
            fields: merged.conflicts.map((key) => labels[key]),
          }
        : null,
    );
  };

  const conflict = problem?.kind === 'conflict' ? problem.latest : null;
  const both = conflict
    ? mergeDraft(base.draft, draft, toDraft(conflict)).conflicts.map(
        (key) => labels[key],
      )
    : [];

  const notice =
    problem === null ? null : problem.kind === 'error' ? (
      <Notice tone="danger" title={`The ${noun} was not saved`}>
        {problem.message}
      </Notice>
    ) : problem.kind === 'merged' ? (
      <Notice title="Latest version loaded, your changes kept">
        {problem.fields.length > 0
          ? `Check these before you save, both sides changed them: ${problem.fields.join(', ')}.`
          : 'No field was changed on both sides. Save when you are ready.'}
      </Notice>
    ) : (
      <Notice tone="warning" title={`This ${noun} changed while you edited it`}>
        <p>
          {both.length > 0
            ? `Both sides changed: ${both.join(', ')}. Your version is still in the form.`
            : 'The other change touches different fields. Your version is still in the form.'}
        </p>
        <div className="mt-3 flex flex-wrap gap-2">
          <Button onClick={() => take(problem.latest, true)}>
            Load latest and keep my changes
          </Button>
          <Button variant="ghost" onClick={() => take(problem.latest, false)}>
            Discard mine
          </Button>
        </div>
      </Notice>
    );

  return {
    record: base.record,
    draft,
    change,
    dirty: !sameValue(draft, base.draft),
    /** Saving waits until the user has chosen how to resolve a conflict. */
    blocked: conflict !== null,
    fail,
    clearProblem: () => setProblem(null),
    notice,
  };
}
