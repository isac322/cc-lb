import { createContext, useContext } from 'react';
import type {
  ConfigEditorResponse,
  ConfigValidationIssue,
} from '../../lib/api';
import type { Replacements } from './draftStore';
import type { JsonObject } from './schema';

/** What every row of the config file needs. */
export interface SettingsContextValue {
  data: ConfigEditorResponse;
  value: JsonObject;
  replacements: Replacements;
  issues: readonly ConfigValidationIssue[];
  canEdit: boolean;
  /** Every editor is open at once (the `form` alternative). */
  form: boolean;
  isOpen: (path: string) => boolean;
  setOpen: (path: string, open: boolean) => void;
  /**
   * The value being typed right now. It is unfinished, so its problems are not
   * reported until typing pauses, the row is left or Done is pressed.
   */
  typing: string | null;
  setTyping: (path: string | null) => void;
  /** The field was left: report its problems, once a press has landed. */
  leaveField: () => void;
  onChange: (next: JsonObject) => void;
}

export const SettingsContext = createContext<SettingsContextValue | null>(null);

export function useSettings(): SettingsContextValue {
  const context = useContext(SettingsContext);
  if (!context) throw new Error('useSettings needs a SettingsContext');
  return context;
}
