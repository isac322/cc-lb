import type { ConfigValidationReport } from '../../lib/api';
import { updateSettingsMarker } from './marker';
import type { JsonObject } from './schema';
import type { SecretPath } from './settingRows';

export type Replacements = Readonly<Record<SecretPath, string | null>>;

/**
 * The edited config file. It lives outside React so that edits survive a visit
 * to another page; typed secrets are part of it and therefore never reach
 * browser storage. It belongs to one signed-in person: see
 * `forgetSettingsDraft`.
 */
export interface SettingsDraft {
  /** The server version the edits started from. */
  readonly base: JsonObject;
  readonly value: JsonObject;
  /**
   * Another number once the values were replaced as a whole: loaded, saved,
   * discarded or brought back. What a row kept from before is then out of date.
   */
  readonly generation: number;
  /** The config file on disk when the edits started. */
  readonly file: JsonObject;
  readonly revision: number;
  /** `base` is a draft kept by the server, not the config file. */
  readonly onServer: boolean;
  readonly savedAtUnixSecs: number | null;
  readonly replacements: Replacements;
  /** Result of the latest check, valid until the next edit. */
  readonly report: ConfigValidationReport | null;
}

/** Read it anywhere; only `publish` changes it. */
export let draft: SettingsDraft | null = null;
let owner = {};
const listeners = new Set<() => void>();

export function publish(next: SettingsDraft | null) {
  if (next === draft) return;
  draft = next;
  for (const listener of listeners) listener();
}

export function currentDraft(): SettingsDraft | null {
  return draft;
}

export function subscribeDraft(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Changes when the draft is forgotten, so that a late Undo restores nothing. */
export function draftOwner(): object {
  return owner;
}

/**
 * Drops the edits and typed secrets when the session ends or another person
 * signs in. Kept apart from the editor, which the sign-in gate must not load.
 */
export function forgetSettingsDraft() {
  owner = {};
  publish(null);
  updateSettingsMarker({
    unsaved: 0,
    onlyInThisTab: false,
    pendingRestart: null,
  });
}
