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
  configSettingName,
  normalizeConfigDraft,
} from '../../lib/configEditorModel';
import { serverSentence } from '../../lib/errors';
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
import {
  ADMIN_PROVIDERS_PATH,
  listChanges,
  reportIsValid,
} from './settingRows';

export type SaveStage = 'draft' | 'check' | 'write' | 'download' | 'discard';

/** What went wrong and how far the save got. */
export interface SaveProblem {
  stage: SaveStage;
  /** The server's words, when they are more than a code. */
  message: string | undefined;
}

function secretFields(replacements: Replacements) {
  const url = replacements['storage.url'];
  const listenerUrl = replacements['storage.pool.listener_url'];
  const clientSecret = replacements[ANTIGRAVITY_CLIENT_SECRET_PATH];
  return {
    // Pasted text often brings a space or a line break with it.
    ...(url === null ? {} : { storage_url_replacement: url.trim() }),
    ...(listenerUrl === null
      ? {}
      : { storage_listener_url_replacement: listenerUrl.trim() }),
    ...(clientSecret === null
      ? {}
      : { antigravity_client_secret_replacement: clientSecret.trim() }),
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

/** Names the setting that the server lets only the deployment change. */
function deploymentOwnedSentence(error: unknown): string | undefined {
  if (
    !(error instanceof ApiError) ||
    error.code !== 'deployment_owned_config' ||
    !isJsonObject(error.body) ||
    typeof error.body.field !== 'string'
  )
    return undefined;
  const { field } = error.body;
  const name = configSettingName(
    field === 'admin.auth' ? ADMIN_PROVIDERS_PATH : field,
  );
  return `${name} (${field}) cannot be changed here. Undo that change, or make it in the config file on the server.`;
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
export function useSettingsSave(
  data: ConfigEditorResponse | undefined,
  {
    hasLocalErrors,
    onWritten,
  }: {
    /** Whether the latest edits have a problem the page already knows. */
    hasLocalErrors: () => boolean;
    onWritten: () => void;
  },
) {
  const queryClient = useQueryClient();
  const saveDraft = useSaveDraft();
  const validate = useValidateConfig();
  const saveFile = useSaveConfigFile();
  const [stage, setStage] = useState<SaveStage | null>(null);
  const [problem, setProblem] = useState<SaveProblem | null>(null);
  const [reviewing, setReviewing] = useState(false);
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
      setProblem({
        stage: reached,
        message: deploymentOwnedSentence(error) ?? serverSentence(error),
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

  /** Checks until the result is about the latest edits. */
  const checkLatest = async (enter: (stage: SaveStage) => void) => {
    for (;;) {
      await storeDraft(enter);
      const sent = currentDraft()?.replacements;
      const report = await check(enter);
      const state = currentDraft();
      if (
        !state ||
        hasLocalErrors() ||
        (state.replacements === sent && isSameJson(state.value, state.base))
      )
        return report;
    }
  };

  /** Problems found on the page need no server round trip. */
  const stopAtLocalErrors = () => {
    if (!hasLocalErrors()) return false;
    setProblem(null);
    setReviewing(true);
    return true;
  };

  const download = () =>
    run(async (enter) => {
      const report = await checkLatest(enter);
      if (stopAtLocalErrors()) return;
      const state = currentDraft();
      if (!state || !report) return;
      if (!report.file.valid) {
        setReviewing(true);
        return;
      }
      enter('download');
      const secrets = secretFields(state.replacements);
      await downloadConfigDraft(
        state.revision,
        secrets.storage_url_replacement,
        secrets.storage_listener_url_replacement,
        secrets.antigravity_client_secret_replacement,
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
    clearProblem: () => setProblem(null),
    closeReview: () => setReviewing(false),
    /** Shows the changes and their problems as they are, without a check. */
    showProblems: () => {
      setProblem(null);
      setReviewing(true);
    },
    review: () => {
      if (stopAtLocalErrors()) return;
      void run(async (enter) => {
        await checkLatest(enter);
        setReviewing(true);
      });
    },
    saveDraftOnly: () =>
      void run(async (enter) => {
        await storeDraft(enter);
        toast.success('Draft saved');
      }),
    checkOnly: () => {
      if (stopAtLocalErrors()) return;
      void run(async (enter) => {
        const report = await checkLatest(enter);
        if (!stopAtLocalErrors() && reportIsValid(report))
          toast.success('The settings are valid');
      });
    },
    download: () => {
      if (!stopAtLocalErrors()) void download();
    },
    downloadStored: () => void downloadStored(),
    write: (count: number) =>
      void run(async (enter) => {
        const state = currentDraft();
        if (!state || !data) return;
        enter('write');
        const saved = await inSession(
          saveFile.mutateAsync({
            expected_revision: state.revision,
            expected_fingerprint: data.file.fingerprint,
            ...secretFields(state.replacements),
          }),
        );
        updateSettingsMarker({ savedAtUnixSecs: saved.saved_at_unix_secs });
        const latest = queryClient.getQueryData<ConfigEditorResponse>(
          qk.configEditor,
        );
        if (latest) restartFrom(latest);
        setReviewing(false);
        onWritten();
        toast.success(
          `${count} ${count === 1 ? 'change' : 'changes'} saved. Restart cc-lb to apply ${count === 1 ? 'it' : 'them'}.`,
        );
      }),
    discard: (count: number, mayStore: boolean) => {
      if (!data || running.current) return;
      setProblem(null);
      const wasOnServer = currentDraft()?.onServer === true;
      const restore = discardEdits(data);
      undoToast({
        key: 'settings-discard',
        message: `${count} ${count === 1 ? 'change' : 'changes'} discarded`,
        onUndo: () => {
          const restored = restore() ? currentDraft() : null;
          // Undo also works from another page, where nothing recounts.
          if (restored)
            updateSettingsMarker({
              unsaved: listChanges(data, restored.value, restored.replacements)
                .length,
              onlyInThisTab: isLocallyEdited(restored),
            });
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
