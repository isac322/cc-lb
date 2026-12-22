import { useSyncExternalStore } from 'react';
import type {
  ConfigEditorResponse,
  ConfigValidationReport,
} from '../../lib/api';
import { ANTIGRAVITY_CLIENT_SECRET_PATH } from '../../lib/configEditorModel';
import { cloneJson, isJsonObject, isSameJson, type JsonObject } from './schema';
import { rebase, SECRET_PATHS, type SecretPath } from './settingRows';

export type Replacements = Readonly<Record<SecretPath, string | null>>;

const NO_REPLACEMENTS: Replacements = {
  'storage.url': null,
  'storage.pool.listener_url': null,
  [ANTIGRAVITY_CLIENT_SECRET_PATH]: null,
};

/**
 * The edited config file. It lives outside React so that edits survive a visit
 * to another page; typed secrets are part of it and therefore never reach
 * browser storage.
 */
export interface SettingsDraft {
  /** The server version the edits started from. */
  readonly base: JsonObject;
  readonly value: JsonObject;
  readonly revision: number;
  /** `base` is a draft kept by the server, not the config file. */
  readonly onServer: boolean;
  readonly savedAtUnixSecs: number | null;
  readonly replacements: Replacements;
  /** Result of the latest check, valid until the next edit. */
  readonly report: ConfigValidationReport | null;
}

let draft: SettingsDraft | null = null;
const listeners = new Set<() => void>();

function publish(next: SettingsDraft | null) {
  if (next === draft) return;
  draft = next;
  for (const listener of listeners) listener();
}

export function currentDraft(): SettingsDraft | null {
  return draft;
}

export function useSettingsDraft(): SettingsDraft | null {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    currentDraft,
    currentDraft,
  );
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

/** Back to the config file. Returns a function that restores the edits. */
export function discardEdits(data: ConfigEditorResponse): () => void {
  const previous = draft;
  if (draft)
    publish({
      ...draft,
      value: cloneJson(data.file_config),
      replacements: NO_REPLACEMENTS,
      report: null,
    });
  return () => {
    if (draft && previous)
      publish({
        ...draft,
        value: previous.value,
        replacements: previous.replacements,
        report: null,
      });
  };
}

/** Drops everything and starts from the server's version. */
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
