import { useQueryClient } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  type ConfigEditorResponse,
  type ConfigValidationReport,
  downloadConfigDraft,
} from '../../lib/api';
import {
  ANTIGRAVITY_CLIENT_SECRET_PATH,
  normalizeConfigDraft,
} from '../../lib/configEditorModel';
import {
  qk,
  useSaveConfigFile,
  useSaveDraft,
  useValidateConfig,
} from '../../lib/queries';
import { undoToast } from '../kit/undoToast';
import { currentDraft, draftOwner, type Replacements } from './draftState';
import {
  discardEdits,
  draftStored,
  isLocallyEdited,
  reportReceived,
  restartFrom,
} from './draftStore';
import { updateSettingsMarker } from './marker';
import { isJsonObject, isSameJson } from './schema';
import { reportIsValid } from './settingRows';

export type SaveStage = 'draft' | 'check' | 'write' | 'download' | 'discard';

/** What went wrong and how far the save got. */
export interface SaveProblem {
  stage: SaveStage;
  message: string;
}

function messageOf(error: unknown, fallback: string): string {
  return (error instanceof Error && error.message) || fallback;
}

function secretFields(replacements: Replacements) {
  const url = replacements['storage.url'];
  const listenerUrl = replacements['storage.pool.listener_url'];
  const clientSecret = replacements[ANTIGRAVITY_CLIENT_SECRET_PATH];
  return {
    ...(url === null ? {} : { storage_url_replacement: url }),
    ...(listenerUrl === null
      ? {}
      : { storage_listener_url_replacement: listenerUrl }),
    ...(clientSecret === null
      ? {}
      : { antigravity_client_secret_replacement: clientSecret }),
  };
}

function reportFrom(error: unknown): ConfigValidationReport | null {
  if (!(error instanceof ApiError) || !isJsonObject(error.body)) return null;
  for (const key of ['validation', 'report']) {
    const candidate = error.body[key];
    if (
      isJsonObject(candidate) &&
      typeof candidate.revision === 'number' &&
      isJsonObject(candidate.file) &&
      isJsonObject(candidate.effective) &&
      Array.isArray(candidate.filesystem) &&
      Array.isArray(candidate.overrides)
    )
      return candidate as unknown as ConfigValidationReport;
  }
  return null;
}

/** The session a save began in is over; nothing of it may go on. */
class SessionEnded extends Error {}

/** Waits for one request, and stops the save if its session ended meanwhile. */
async function inSession<T>(request: Promise<T>): Promise<T> {
  const owner = draftOwner();
  try {
    return await request;
  } finally {
    // biome-ignore lint/correctness/noUnsafeFinally: it replaces any outcome.
    if (owner !== draftOwner()) throw new SessionEnded();
  }
}

/**
 * The one save path: store the draft, check it, let a person review it, write
 * the file. Every step can fail; the edits stay in the draft store either way.
 */
export function useSettingsSave(data: ConfigEditorResponse | undefined) {
  const queryClient = useQueryClient();
  const saveDraft = useSaveDraft();
  const validate = useValidateConfig();
  const saveFile = useSaveConfigFile();
  const [stage, setStage] = useState<SaveStage | null>(null);
  const [problem, setProblem] = useState<SaveProblem | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [lockoutRequired, setLockoutRequired] = useState(false);
  const running = useRef(false);

  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: qk.configEditor });

  /** Runs one step after another; the first failure names its step. */
  const run = async (
    work: (enter: (stage: SaveStage) => void) => Promise<void>,
  ) => {
    if (running.current || !data) return;
    running.current = true;
    let reached: SaveStage = 'draft';
    setProblem(null);
    try {
      await work((next) => {
        reached = next;
        setStage(next);
      });
    } catch (error) {
      if (error instanceof SessionEnded) return;
      const report = reportFrom(error);
      const state = currentDraft();
      if (report && state) reportReceived(report, state.replacements);
      if (
        error instanceof ApiError &&
        error.code === 'self_lockout_confirmation_required'
      )
        setLockoutRequired(true);
      else
        setProblem({
          stage: reached,
          message: messageOf(error, 'The server gave no reason.'),
        });
      // A conflict shows itself once the newer version is here.
      if (error instanceof ApiError && error.status === 409) void refresh();
    } finally {
      running.current = false;
      setStage(null);
    }
  };

  const storeDraft = async (enter: (stage: SaveStage) => void) => {
    const state = currentDraft();
    if (!state || !data) return;
    if (state.onServer && isSameJson(state.value, state.base)) return;
    enter('draft');
    const submitted = normalizeConfigDraft(data.schema, state.value);
    const saved = await inSession(
      saveDraft.mutateAsync({
        draft: submitted,
        expected_revision: state.revision,
      }),
    );
    draftStored(
      state.value,
      submitted,
      saved.revision,
      saved.saved_at_unix_secs,
    );
  };

  const check = async (enter: (stage: SaveStage) => void) => {
    const state = currentDraft();
    if (!state) return null;
    enter('check');
    const report = await inSession(
      validate.mutateAsync({
        expected_revision: state.revision,
        ...secretFields(state.replacements),
      }),
    );
    reportReceived(report, state.replacements);
    return report;
  };

  const download = () =>
    run(async (enter) => {
      await storeDraft(enter);
      const report = await check(enter);
      const state = currentDraft();
      if (!state || !report) return;
      if (!report.file.valid) {
        setReviewing(true);
        return;
      }
      enter('download');
      await downloadConfigDraft(
        state.revision,
        state.replacements['storage.url'] ?? undefined,
        state.replacements['storage.pool.listener_url'] ?? undefined,
        state.replacements[ANTIGRAVITY_CLIENT_SECRET_PATH] ?? undefined,
      );
      setReviewing(false);
      toast.success('TOML downloaded');
    });

  /** For roles that may export but not validate: the draft as it stands. */
  const downloadStored = () =>
    run(async (enter) => {
      const state = currentDraft();
      if (!state) return;
      enter('download');
      await downloadConfigDraft(state.revision);
      toast.success('TOML downloaded');
    });

  return {
    stage,
    problem,
    reviewing,
    lockoutRequired,
    clearProblem: () => setProblem(null),
    closeReview: () => {
      setReviewing(false);
      setLockoutRequired(false);
    },
    /** Opens the review; problems found locally need no server round trip. */
    review: (hasLocalErrors: boolean) => {
      if (hasLocalErrors) {
        setProblem(null);
        setReviewing(true);
        return;
      }
      void run(async (enter) => {
        await storeDraft(enter);
        await check(enter);
        setReviewing(true);
      });
    },
    saveDraftOnly: () =>
      void run(async (enter) => {
        await storeDraft(enter);
        toast.success('Draft saved');
      }),
    checkOnly: () =>
      void run(async (enter) => {
        await storeDraft(enter);
        const report = await check(enter);
        if (reportIsValid(report)) toast.success('The settings are valid');
      }),
    download: () => void download(),
    downloadStored: () => void downloadStored(),
    write: (acknowledged: boolean, count: number) =>
      void run(async (enter) => {
        const state = currentDraft();
        if (!state || !data) return;
        enter('write');
        const saved = await inSession(
          saveFile.mutateAsync({
            expected_revision: state.revision,
            expected_fingerprint: data.file.fingerprint,
            ...secretFields(state.replacements),
            confirm_self_lockout: acknowledged,
          }),
        );
        updateSettingsMarker({ savedAtUnixSecs: saved.saved_at_unix_secs });
        const latest = queryClient.getQueryData<ConfigEditorResponse>(
          qk.configEditor,
        );
        if (latest) restartFrom(latest);
        setReviewing(false);
        setLockoutRequired(false);
        toast.success(
          `Saved ${count} ${count === 1 ? 'change' : 'changes'}. Restart cc-lb to apply ${count === 1 ? 'it' : 'them'}.`,
        );
      }),
    discard: (count: number, mayStore: boolean) => {
      if (!data || running.current) return;
      setProblem(null);
      const wasOnServer = currentDraft()?.onServer === true;
      const restore = discardEdits(data);
      undoToast({
        message: `${count} ${count === 1 ? 'change' : 'changes'} discarded`,
        onUndo: () => {
          // Undo also works from another page, where nothing recounts.
          if (restore())
            updateSettingsMarker({ unsaved: count, onlyInThisTab: true });
        },
      });
      const state = currentDraft();
      if (wasOnServer && mayStore && state && isLocallyEdited(state))
        // The server keeps drafts, so its copy has to go back as well.
        void run(async (enter) => {
          enter('discard');
          await storeDraft(() => {});
        });
    },
  };
}

export type SettingsSave = ReturnType<typeof useSettingsSave>;
