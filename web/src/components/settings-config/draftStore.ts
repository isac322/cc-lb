import { useSyncExternalStore } from 'react';
import type {
  ConfigEditorResponse,
  ConfigValidationReport,
} from '../../lib/api';
import {
  ANTIGRAVITY_CLIENT_SECRET_PATH,
  getConfigValue,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import {
  currentDraft,
  draft,
  draftOwner,
  publish,
  type Replacements,
  type SettingsDraft,
  subscribeDraft,
} from './draftState';
import { cloneJson, isJsonObject, isSameJson, type JsonObject } from './schema';
import { rebase, SECRET_PATHS, type SecretPath } from './settingRows';

export const NO_REPLACEMENTS: Replacements = {
  'storage.url': null,
  'storage.pool.listener_url': null,
  [ANTIGRAVITY_CLIENT_SECRET_PATH]: null,
};

export function useSettingsDraft(): SettingsDraft | null {
  return useSyncExternalStore(subscribeDraft, currentDraft, currentDraft);
}

function hasReplacement(replacements: Replacements): boolean {
  return SECRET_PATHS.some((path) => replacements[path] !== null);
}

/** Edits that exist only in this tab. */
export function isLocallyEdited(state: SettingsDraft): boolean {
  return (
    hasReplacement(state.replacements) || !isSameJson(state.value, state.base)
  );
}

let generation = 0;

function serverVersion(data: ConfigEditorResponse): JsonObject {
  const source = data.draft ?? data.file_config;
  return isJsonObject(source) ? source : {};
}

/** The server moved on while this tab has edits. */
export function isBehind(
  state: SettingsDraft,
  data: ConfigEditorResponse,
): boolean {
  if (!isLocallyEdited(state) || data.revision < state.revision) return false;
  return (
    data.revision > state.revision ||
    (!state.onServer &&
      data.draft === null &&
      !isSameJson(state.base, data.file_config))
  );
}

function fromServer(data: ConfigEditorResponse): SettingsDraft {
  const base = cloneJson(serverVersion(data));
  return {
    base,
    value: base,
    generation: ++generation,
    file: data.file_config,
    revision: data.revision,
    onServer: data.draft !== null,
    savedAtUnixSecs: data.saved_at_unix_secs,
    replacements: NO_REPLACEMENTS,
    report: null,
  };
}

/** Takes the server's version unless that would drop edits. */
export function adoptServerVersion(data: ConfigEditorResponse) {
  if (draft) {
    if (isLocallyEdited(draft) || data.revision < draft.revision) return;
    if (
      draft.revision === data.revision &&
      draft.onServer === (data.draft !== null) &&
      isSameJson(draft.base, serverVersion(data))
    )
      return;
  }
  publish(fromServer(data));
}

export function editSettings(value: JsonObject) {
  if (draft) publish({ ...draft, value, report: null });
}

export function replaceSecret(path: SecretPath, secret: string | null) {
  if (draft)
    publish({
      ...draft,
      replacements: { ...draft.replacements, [path]: secret },
      report: null,
    });
}

/** Puts typed secrets back as they were; the ones not named stay. */
export function restoreSecrets(replacements: Partial<Replacements>) {
  if (draft)
    publish({
      ...draft,
      replacements: { ...draft.replacements, ...replacements },
      report: null,
    });
}

/** Another database: URLs typed for the old one do not apply. */
export function forgetDatabaseUrls() {
  if (draft)
    publish({
      ...draft,
      replacements: {
        ...NO_REPLACEMENTS,
        [ANTIGRAVITY_CLIENT_SECRET_PATH]:
          draft.replacements[ANTIGRAVITY_CLIENT_SECRET_PATH],
      },
      report: null,
    });
}

/** The server stored `submitted`; edits made meanwhile stay on top of it. */
export function draftStored(
  edited: JsonObject,
  submitted: JsonObject,
  revision: number,
  savedAtUnixSecs: number,
) {
  if (!draft) return;
  publish({
    ...draft,
    base: submitted,
    value: isSameJson(draft.value, edited) ? submitted : draft.value,
    revision,
    onServer: true,
    savedAtUnixSecs,
    report: null,
  });
}

export function reportReceived(
  report: ConfigValidationReport,
  replacements: Replacements,
) {
  if (
    draft &&
    draft.revision === report.revision &&
    draft.replacements === replacements &&
    isSameJson(draft.value, draft.base)
  )
    publish({ ...draft, report });
}

/**
 * Back to the config file, or to the newer version someone else saved. Returns
 * a function that restores the edits below everything edited since, or says no
 * when the session they belonged to is over.
 */
export function discardEdits(data: ConfigEditorResponse): () => boolean {
  const previous = draft;
  const owner = draftOwner();
  if (!previous) return () => false;
  const behind = isBehind(previous, data);
  const cleared = behind
    ? fromServer(data)
    : {
        ...previous,
        value: cloneJson(data.file_config),
        generation: ++generation,
        replacements: NO_REPLACEMENTS,
        report: null,
      };
  publish(cleared);
  return () => {
    if (!draft || owner !== draftOwner()) return false;
    const restored = behind
      ? rebase(data.schema, previous.base, previous.value, cleared.value).value
      : previous.value;
    const typed = Object.fromEntries(
      SECRET_PATHS.map((path) => [
        path,
        draft?.replacements[path] ?? previous.replacements[path],
      ]),
    ) as Replacements;
    publish({
      ...draft,
      value: rebase(data.schema, cleared.value, draft.value, restored).value,
      generation: ++generation,
      replacements: typed,
      report: null,
    });
    return true;
  };
}

/**
 * The file as `version` had it, with the secrets of `file`. What only the
 * deployment may change keeps its current value too, because the server
 * refuses to save anything else.
 */
export function restoredFile(file: JsonObject, version: JsonObject) {
  let value: unknown = version;
  const keepCurrent = (path: string) => {
    const current = getConfigValue(file, path);
    value =
      current === undefined || current === null
        ? unsetConfigValue(value, path)
        : setConfigValue(value, path, current);
  };
  keepCurrent('admin.auth');
  keepCurrent('upstream_wif');
  keepCurrent('listener.admin_addr');
  // Of the storage settings only the PostgreSQL pool is not the deployment's.
  keepCurrent('storage');
  const isPostgres = (config: JsonObject) =>
    getConfigValue(config, 'storage.kind') === 'postgres';
  if (isPostgres(file) && isPostgres(version)) {
    value = setConfigValue(
      value,
      'storage.pool',
      getConfigValue(version, 'storage.pool') ?? {},
    );
    keepCurrent('storage.pool.listener_url');
  }
  // A stored secret cannot be read back, so no version takes it away. The
  // server fills it in only where the draft has its marker.
  for (const path of SECRET_PATHS)
    if (getConfigValue(file, path)) keepCurrent(path);
  return cloneJson(value as JsonObject);
}

/** Replaces the draft with a saved version; nothing is sent. */
export function restoreVersion(
  data: ConfigEditorResponse,
  version: JsonObject,
) {
  const from = draft && !isBehind(draft, data) ? draft : fromServer(data);
  publish({
    ...from,
    value: restoredFile(data.file_config, version),
    generation: ++generation,
    replacements: NO_REPLACEMENTS,
    report: null,
  });
}

/** Starts from the server's version. */
export function restartFrom(data: ConfigEditorResponse) {
  publish(fromServer(data));
}

/** Loads the server's version and puts this tab's edits on top. */
export function loadLatestKeepingEdits(data: ConfigEditorResponse): string[] {
  if (!draft) return [];
  const next = fromServer(data);
  const { value, conflicts } = rebase(
    data.schema,
    draft.base,
    draft.value,
    next.base,
  );
  publish({ ...next, value, replacements: draft.replacements });
  return conflicts;
}
