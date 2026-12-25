import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { TriangleAlert } from 'lucide-react';
import {
  createContext,
  type KeyboardEvent,
  type ReactNode,
  useContext,
  useId,
  useRef,
  useState,
} from 'react';
import type { ConfigValidationIssue } from '../../lib/api';
import {
  ANTIGRAVITY_CLIENT_SECRET_PATH,
  type ConfigEditorLeafKind,
  type ConfigPath,
  classifyConfigLeaf,
  configKeyLabel,
  configPathToString,
  configSettingName,
  configSettingText,
  getConfigValue,
  HIDDEN_URL_MARKER,
  parseConfigPath,
  resolveConfigSchema,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import { useLocale } from '../../lib/locale';
import { CodeBlock } from '../kit/CopyField';
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { ValueRow } from '../kit/ValueRow';
import { Button, ConfirmDialog, cx, INPUT_CLASS } from '../ui/primitives';
import { Select } from '../ui/Select';
import {
  forgetDatabaseUrls,
  replaceSecret,
  restoreSecrets,
} from './draftStore';
import { ScalarEditor } from './editors';
import { useSettings } from './SettingsContext';
import {
  cloneJson,
  isJsonObject,
  isSameJson,
  type JsonObject,
  objectProperties,
} from './schema';
import {
  boundsOf,
  formatBound,
  formatInterval,
  formatSetting,
  hiddenUrlPaths,
  isSecretMissing,
  isSecretPath,
  JOB_FIELD_LABELS,
  localError,
  overrideSource,
  pathContains,
  readSetting,
  SECRET_PATHS,
  type SecretPath,
  type SettingReading,
  type SettingRow,
  scalarInfo,
  schemaAtPath,
  secretProblem,
  settingRisk,
  withoutHiddenUrls,
} from './settingRows';

export const INLINE_LINK_CLASS =
  'relative rounded-xs text-accent-text underline underline-offset-2 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 touch-target';

/** Facts for people who edit the file by hand, below the editor. */
function Facts({
  rows,
}: {
  rows: readonly { label: string; value: ReactNode }[];
}) {
  return (
    <dl className="grid grid-cols-[max-content_minmax(0,1fr)] gap-x-4 gap-y-1 text-body-sm">
      {rows.map((row) => (
        <div key={row.label} className="contents">
          <dt className="text-text-faint">{row.label}</dt>
          <dd className="m-0 min-w-0 text-text-muted [overflow-wrap:anywhere]">
            {row.value}
          </dd>
        </div>
      ))}
    </dl>
  );
}

export function ConfigKey({ path }: { path: string }) {
  return (
    <code className="font-mono text-[0.78125rem] [overflow-wrap:anywhere]">
      {path}
    </code>
  );
}

export function Risk({ children }: { children: ReactNode }) {
  return (
    <p className="flex items-start gap-2 text-body-sm text-warn-text">
      <TriangleAlert
        aria-hidden="true"
        strokeWidth={1.75}
        className="mt-px size-4 shrink-0"
      />
      <span className="min-w-0">{children}</span>
    </p>
  );
}

export function IssueText({
  id,
  messages,
}: {
  id?: string;
  messages: readonly { text: string; error: boolean }[];
}) {
  if (messages.length === 0) return null;
  return (
    <div id={id} className="flex flex-col gap-0.5 text-body-sm">
      {messages.map(({ text, error }) => (
        <p key={text} className={error ? 'text-danger-text' : 'text-warn-text'}>
          {text}
        </p>
      ))}
    </div>
  );
}

/** The file and the running settings can both report the same problem. */
function toMessages(issues: readonly ConfigValidationIssue[]) {
  const messages = new Map<string, boolean>();
  for (const { message, severity } of issues)
    messages.set(message, messages.get(message) || severity === 'error');
  return [...messages].map(([text, error]) => ({ text, error }));
}

/** A closed row's value, its qualifier, and its problems on their own line. */
export function RowValue({
  faint = false,
  note,
  messages,
  children,
}: {
  faint?: boolean;
  note?: ReactNode;
  messages: readonly { text: string; error: boolean }[];
  children: ReactNode;
}) {
  return (
    <>
      <span className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
        <span className={cx('min-w-0', faint && 'font-normal text-text-faint')}>
          {children}
        </span>
        {note ? (
          <span className="text-body-sm font-normal text-text-faint">
            {note}
          </span>
        ) : null}
      </span>
      {messages.length > 0 ? (
        <span className="block pt-0.5 font-normal">
          <IssueText messages={messages} />
        </span>
      ) : null}
    </>
  );
}

/** Puts the keyboard on the field of a config path. */
export function focusField(path: string) {
  [...document.querySelectorAll<HTMLElement>('[data-field-path]')]
    .find((field) => field.dataset.fieldPath === path)
    ?.focus();
}

/** What a hand-written value has to look like. */
function formatHint(path: string, kind: ConfigEditorLeafKind): string | null {
  switch (classifyConfigLeaf(path, kind).presentation) {
    case 'address':
      return 'IP address and port, for example 0.0.0.0:8080 or [::]:8080';
    case 'env':
      return 'Name of an environment variable. Its value is never stored or shown here.';
    case 'path':
      return 'Path on the cc-lb host';
    case 'url':
      return path.startsWith('storage.')
        ? 'PostgreSQL connection URL, postgres://user:password@host/database'
        : 'Full URL, starting with https:// or http://';
    default:
      return null;
  }
}

/** The draft with one value set, or left out again when it adds nothing. */
function withValue(
  draft: JsonObject,
  path: string,
  reading: SettingReading,
  next: unknown,
): JsonObject {
  const leftOut =
    next === undefined ||
    (reading.file === undefined && isSameJson(next, reading.fallback));
  return (
    leftOut ? unsetConfigValue(draft, path) : setConfigValue(draft, path, next)
  ) as JsonObject;
}

/**
 * Escape in an opened row: closes it, and asks first when something was
 * changed since it opened. A popup of the row handles its own Escape.
 */
export function RowEscape({
  open,
  subject,
  changed,
  onRestore,
  onClose,
  children,
  ...rest
}: {
  open: boolean;
  /** What the question names. */
  subject: string;
  changed: () => boolean;
  /** Puts back what was there when the row opened. */
  onRestore: () => void;
  onClose: () => void;
  children: ReactNode;
} & Omit<React.ComponentProps<'div'>, 'onKeyDown'>) {
  const [asking, setAsking] = useState(false);
  // Back answers the question with "Keep editing".
  useOverlayHistory(asking, () => setAsking(false));
  const cameFrom = useRef<HTMLElement | null>(null);
  const rowRef = useRef<HTMLDivElement>(null);
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const { target } = event;
    if (
      !open ||
      event.key !== 'Escape' ||
      event.defaultPrevented ||
      !(target instanceof HTMLElement) ||
      // Popups and dialogs are children in React only.
      !event.currentTarget.contains(target) ||
      target.getAttribute('aria-expanded') === 'true'
    )
      return;
    event.preventDefault();
    if (!changed()) {
      onClose();
      return;
    }
    cameFrom.current = target;
    setAsking(true);
  };
  return (
    // A toast covers neither the fields nor the buttons of an opened row.
    <div
      {...rest}
      ref={rowRef}
      data-toast-clear={open ? '' : undefined}
      onKeyDown={onKeyDown}
    >
      {children}
      <ConfirmDialog
        open={asking}
        onOpenChange={setAsking}
        title={`Discard changes to ${subject}?`}
        cancelLabel="Keep editing"
        confirmLabel="Discard changes"
        destructive
        finalFocus={() =>
          // Discarded, the row is closed and its first button is Edit.
          cameFrom.current?.isConnected
            ? cameFrom.current
            : (rowRef.current?.querySelector('button') ?? false)
        }
        onConfirm={() => {
          onRestore();
          onClose();
        }}
      />
    </div>
  );
}

/** The pressed button disappears with its reason; the keyboard stays here. */
function keepFocus(button: HTMLElement) {
  const row = button.closest('[data-config-path]');
  row?.querySelector<HTMLElement>('[data-row-done]')?.focus();
}

/** Makes the values of now the ones Escape goes back to. */
const RenewOpened = createContext<() => void>(() => {});

/** Buttons of an opened row. Enter does what Done does. */
function RowActions({
  name,
  path,
  changed,
  isSet,
  defaultText,
  onDone,
  onReset,
  onUnset,
}: {
  name: string;
  path: string;
  changed: boolean;
  isSet: boolean;
  /** What the value goes back to; none means it can only leave the file. */
  defaultText: string | null;
  /** Closes the row; given when something may keep it open. */
  onDone?: () => void;
  onReset: () => void;
  onUnset?: () => void;
}) {
  const { setOpen } = useSettings();
  const renewOpened = useContext(RenewOpened);
  return (
    <div className="-ml-3 flex flex-wrap items-center gap-1">
      <Button
        variant="ghost"
        className="!text-text"
        aria-label={`Done with ${name}`}
        data-row-done=""
        onClick={onDone ?? (() => setOpen(path, false))}
      >
        Done
      </Button>
      {changed ? (
        <Button
          variant="ghost"
          aria-label={`Undo change to ${name}`}
          onClick={(event) => {
            onReset();
            renewOpened();
            keepFocus(event.currentTarget);
          }}
        >
          Undo change
        </Button>
      ) : null}
      {isSet && onUnset ? (
        <Button
          variant="ghost"
          aria-label={
            defaultText === null
              ? `Remove ${name} from file`
              : `Use default for ${name}: ${defaultText}`
          }
          onClick={(event) => {
            onUnset();
            renewOpened();
            keepFocus(event.currentTarget);
          }}
        >
          {defaultText === null
            ? 'Remove from file'
            : `Use default: ${defaultText}`}
        </Button>
      ) : null}
    </div>
  );
}

/** Keeps typing simple in an opened row: Enter does what Done does. */
function EditorFrame({
  path,
  onDone,
  children,
}: {
  path: string;
  onDone?: () => void;
  children: ReactNode;
}) {
  const { setOpen, leaveField } = useSettings();
  return (
    <div
      onBlur={leaveField}
      onKeyDown={(event) => {
        if (
          event.key !== 'Enter' ||
          event.defaultPrevented ||
          !(event.target instanceof HTMLInputElement) ||
          !event.currentTarget.contains(event.target) ||
          event.target.type === 'checkbox'
        )
          return;
        event.preventDefault();
        if (onDone) onDone();
        else setOpen(path, false);
      }}
    >
      {children}
    </div>
  );
}

function valueNote(
  path: string,
  reading: SettingReading,
  locale: string,
): string | null {
  if (reading.override) {
    const source = `set by ${overrideSource(reading.override)}`;
    return reading.changed ? `file only, ${source}` : source;
  }
  if (reading.changed)
    return `was ${formatSetting(path, reading.file ?? reading.fallback, locale)}`;
  if (reading.awaitingRestart)
    return reading.running === undefined
      ? 'after a restart'
      : `running ${formatSetting(path, reading.running, locale)} until restart`;
  return reading.isDefault && reading.shown !== undefined ? 'default' : null;
}

function OverrideHelp({ reading }: { reading: SettingReading }) {
  const { effective: locale } = useLocale();
  const { override } = reading;
  if (!override) return null;
  return (
    <p className="text-body-sm text-text-muted">
      {`cc-lb runs with ${
        override.sensitive
          ? 'a hidden value'
          : formatSetting(
              override.path,
              override.effective_value ?? reading.running,
              locale,
            )
      } from ${overrideSource(override)}. The value here applies only after you remove that.`}
    </p>
  );
}

/** The value "Use default" sets, as its button names it. */
function fallbackText(
  path: string,
  reading: SettingReading,
  locale: string,
): string | null {
  return reading.fallback === undefined
    ? null
    : formatSetting(path, reading.fallback, locale);
}

/** What neither the row, its note nor its buttons say. */
function detailFacts(
  path: string,
  reading: SettingReading,
  locale: string,
  canEdit: boolean,
  format: { label: string; value: string } | null,
) {
  const facts: { label: string; value: ReactNode }[] = [
    { label: 'Config key', value: <ConfigKey path={path} /> },
  ];
  if (format) facts.push(format);
  if (!canEdit && reading.fallback !== undefined && !reading.isDefault)
    facts.push({
      label: 'Default',
      value: formatSetting(path, reading.fallback, locale),
    });
  if (reading.override && (reading.changed || !canEdit))
    facts.push({
      label: 'In the file',
      value:
        reading.file === undefined
          ? 'Not set'
          : formatSetting(path, reading.file, locale),
    });
  if (reading.changed && reading.awaitingRestart && !reading.override)
    facts.push({
      label: 'Running',
      value:
        reading.running === undefined
          ? 'Not set'
          : formatSetting(path, reading.running, locale),
    });
  return facts;
}

function ScalarRow({ row }: { row: Extract<SettingRow, { kind: 'value' }> }) {
  const settings = useSettings();
  const { data, value, canEdit, isOpen, setOpen, onChange } = settings;
  const { typing, setTyping } = settings;
  const { effective: locale } = useLocale();
  const errorId = useId();
  const { path, leaf } = row;
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const info = scalarInfo(data.schema, leaf.schema);
  const reading = readSetting(data, value, path);
  const risk = settingRisk(path, reading.shown);
  const problem = reading.changed
    ? localError(path, info, reading.draft, locale)
    : null;
  const local = typing === path ? null : problem;
  const messages = local
    ? [{ text: local, error: true }]
    : toMessages(leaf.issues);
  const invalid = messages.some((message) => message.error);
  const hidden = hiddenUrlPaths(reading.draft).length > 0;
  const shown =
    reading.override && !reading.changed
      ? reading.running
      : hidden
        ? undefined
        : reading.shown;
  const note = leaf.unknown
    ? reading.changed
      ? 'unknown key, changed'
      : 'unknown key'
    : valueNote(path, reading, locale);
  const write = (next: unknown) => {
    if (info.type === 'text' || info.type === 'number') setTyping(path);
    onChange(withValue(value, path, reading, next));
  };
  const done = () => {
    setTyping(null);
    if (problem) focusField(path);
    else setOpen(path, false);
  };
  const { minimum, maximum } = boundsOf(path, info);
  const range =
    minimum === undefined
      ? maximum === undefined
        ? undefined
        : `Up to ${formatBound(path, maximum, locale)}`
      : maximum === undefined
        ? `${formatBound(path, minimum, locale)} or more`
        : `${formatBound(path, minimum, locale)} to ${formatBound(path, maximum, locale)}`;
  const format = formatHint(path, leaf.kind);
  const facts = detailFacts(
    path,
    reading,
    locale,
    canEdit,
    range
      ? { label: 'Allowed', value: range }
      : format
        ? { label: 'Format', value: format }
        : null,
  );
  const editable = canEdit && info.type !== 'unknown';
  const editing = editable && isOpen(path);
  return (
    <ValueRow
      label={name}
      value={
        <RowValue faint={shown === undefined} note={note} messages={messages}>
          {formatSetting(path, shown, locale)}
        </RowValue>
      }
      // An error takes the place right under the field; the note follows it.
      note={editing && messages.length === 0 && !reading.override ? note : null}
      help={text ? text.help : info.description}
      editLabel={`Edit ${name}`}
      onEdit={editable ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path} onDone={done}>
            <ScalarEditor
              label={name}
              path={path}
              info={info}
              value={withoutHiddenUrls(reading.draft)}
              fallback={reading.fallback}
              invalid={invalid}
              describedBy={messages.length > 0 ? errorId : undefined}
              onChange={write}
            />
            <div role="status" className="pt-1.5 empty:hidden">
              <IssueText id={errorId} messages={messages} />
            </div>
            {messages.length > 0 && note && !reading.override ? (
              <p className="pt-1 text-caption text-text-faint">{note}</p>
            ) : null}
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {risk ? <Risk>{risk}</Risk> : null}
          <OverrideHelp reading={reading} />
          <Facts rows={facts} />
          {canEdit ? (
            <RowActions
              name={name}
              path={path}
              changed={reading.changed}
              isSet={
                !reading.isDefault &&
                !isSameJson(reading.draft, reading.fallback)
              }
              defaultText={fallbackText(path, reading, locale)}
              onDone={done}
              onReset={() => {
                write(cloneJson(reading.file));
                setTyping(null);
              }}
              onUnset={() => {
                write(undefined);
                setTyping(null);
              }}
            />
          ) : null}
        </>
      }
    />
  );
}

/** A stored value that is never shown, only replaced or removed. */
function SecretRow({ path }: { path: SecretPath }) {
  const {
    data,
    value,
    replacements,
    issues,
    canEdit,
    isOpen,
    setOpen,
    typing,
    setTyping,
    onChange,
  } = useSettings();
  const errorId = useId();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const replacement = replacements[path];
  const format = formatHint(path, 'string');
  const word = path === ANTIGRAVITY_CLIENT_SECRET_PATH ? 'secret' : 'URL';
  const missing = isSecretMissing(data, value, path);
  const stored = reading.draft !== undefined && !missing;
  const problem = secretProblem(data, value, path, replacement);
  const local = typing === path ? null : problem;
  const messages = local
    ? [{ text: local, error: true }]
    : toMessages(issues.filter((issue) => issue.path === path));
  const done = () => {
    setTyping(null);
    if (problem) focusField(path);
    else setOpen(path, false);
  };
  const risk = settingRisk(path);
  const state =
    replacement !== null
      ? `New ${word} typed, not shown`
      : stored
        ? 'Stored, not shown'
        : reading.override
          ? `Set by ${overrideSource(reading.override)}`
          : `No ${word} stored`;
  const removed = !stored && reading.file !== undefined;
  const editing = canEdit && isOpen(path);
  return (
    <ValueRow
      label={name}
      value={
        <RowValue
          faint={!stored && replacement === null}
          note={removed && replacement === null ? 'removed, was stored' : null}
          messages={messages}
        >
          <span data-agent-secret="">{state}</span>
        </RowValue>
      }
      note={editing ? state : null}
      help={text?.help}
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path} onDone={done}>
            <Input
              type="password"
              autoComplete="new-password"
              data-field-path={path}
              data-agent-secret=""
              aria-label={`New ${name}`}
              aria-describedby={messages.length > 0 ? errorId : undefined}
              aria-invalid={
                messages.some((message) => message.error) || undefined
              }
              className={cx(INPUT_CLASS, 'max-w-form')}
              placeholder={
                stored ? `New ${word}, replaces the stored one` : `New ${word}`
              }
              value={replacement ?? ''}
              onChange={(event) => {
                setTyping(path);
                const typed = event.currentTarget.value;
                replaceSecret(path, typed.trim() ? typed : null);
              }}
            />
            <div role="status" className="pt-1.5 empty:hidden">
              <IssueText id={errorId} messages={messages} />
            </div>
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {risk ? <Risk>{risk}</Risk> : null}
          <Facts
            rows={[
              { label: 'Config key', value: <ConfigKey path={path} /> },
              ...(format ? [{ label: 'Format', value: format }] : []),
            ]}
          />
          {canEdit ? (
            <RowActions
              name={name}
              path={path}
              changed={replacement !== null || reading.changed}
              isSet={reading.draft !== undefined}
              defaultText={null}
              onDone={done}
              onReset={() => {
                replaceSecret(path, null);
                if (reading.changed)
                  onChange(
                    (reading.file === undefined
                      ? unsetConfigValue(value, path)
                      : setConfigValue(
                          value,
                          path,
                          reading.file,
                        )) as JsonObject,
                  );
              }}
              onUnset={() => {
                replaceSecret(path, null);
                onChange(unsetConfigValue(value, path) as JsonObject);
              }}
            />
          ) : null}
        </>
      }
    />
  );
}

/** An optional block such as TLS: on and off, its settings are rows below. */
function BlockRow({ path }: { path: string }) {
  const { data, value, issues, canEdit, isOpen, setOpen, onChange } =
    useSettings();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const on = isJsonObject(reading.draft);
  // Off, the settings behind the switch have no rows that could be found.
  const schema = on ? null : schemaAtPath(data.schema, path);
  const holds = Object.keys(schema ? objectProperties(data.schema, schema) : {})
    .map((key) => configSettingName(`${path}.${key}`))
    .join(', ');
  const wasOn = isJsonObject(reading.file);
  const messages = toMessages(issues.filter((issue) => issue.path === path));
  const editing = canEdit && isOpen(path);
  const note =
    on !== wasOn
      ? `was ${wasOn ? 'On' : 'Off'}`
      : reading.override
        ? `set by ${overrideSource(reading.override)}`
        : on
          ? null
          : 'default';
  return (
    <ValueRow
      label={name}
      value={
        <RowValue note={note} messages={messages}>
          {on || (reading.override && reading.running) ? 'On' : 'Off'}
        </RowValue>
      }
      note={editing && !reading.override ? note : null}
      help={text?.help}
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path}>
            <ScalarEditor
              label={name}
              path={path}
              info={{
                type: 'boolean',
                integer: false,
                required: false,
                options: [],
              }}
              value={on}
              fallback={undefined}
              invalid={false}
              onChange={(next) =>
                onChange(
                  (next === true
                    ? setConfigValue(
                        value,
                        path,
                        wasOn ? cloneJson(reading.file) : {},
                      )
                    : unsetConfigValue(value, path)) as JsonObject,
                )
              }
            />
            <IssueText messages={messages} />
          </EditorFrame>
        ) : null
      }
      details={
        <>
          <OverrideHelp reading={reading} />
          <Facts
            rows={[
              { label: 'Config key', value: <ConfigKey path={path} /> },
              ...(holds ? [{ label: 'When on', value: holds }] : []),
            ]}
          />
          {canEdit ? (
            <RowActions
              name={name}
              path={path}
              changed={on !== wasOn}
              isSet={false}
              defaultText={null}
              onReset={() =>
                onChange(
                  (wasOn
                    ? setConfigValue(value, path, cloneJson(reading.file))
                    : unsetConfigValue(value, path)) as JsonObject,
                )
              }
            />
          ) : null}
        </>
      }
    />
  );
}

/** The choice between alternatives; the others' settings leave the file. */
function ChoiceRow({ row }: { row: Extract<SettingRow, { kind: 'choice' }> }) {
  const { data, value, issues, canEdit, isOpen, setOpen, onChange } =
    useSettings();
  const { effective: locale } = useLocale();
  const { path, block, variants } = row;
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const risk = settingRisk(path);
  const messages = toMessages(issues.filter((issue) => issue.path === path));
  const editing = canEdit && isOpen(path);
  const choose = (kind: string) => {
    const variant = variants.find((candidate) => candidate.kind === kind);
    if (!variant || kind === reading.shown) return;
    if (block === 'storage') forgetDatabaseUrls();
    const filed = getConfigValue(data.file_config, block);
    onChange(
      setConfigValue(
        value,
        block,
        // Going back to the file's own choice brings its settings back.
        isJsonObject(filed) && filed[variant.property] === kind
          ? cloneJson(filed)
          : { [variant.property]: kind },
      ) as JsonObject,
    );
  };
  return (
    <ValueRow
      label={name}
      value={
        <RowValue note={valueNote(path, reading, locale)} messages={messages}>
          {formatSetting(
            path,
            reading.override && !reading.changed
              ? reading.running
              : reading.shown,
            locale,
          )}
        </RowValue>
      }
      note={
        editing && !reading.override ? valueNote(path, reading, locale) : null
      }
      help={text?.help}
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path}>
            <Select
              className="w-full max-w-form"
              data-field-path={path}
              aria-label={name}
              value={String(reading.shown ?? '')}
              options={variants.map((variant) => ({
                value: variant.kind,
                label:
                  text?.options?.[variant.kind] ?? configKeyLabel(variant.kind),
              }))}
              onChange={choose}
            />
            <IssueText messages={messages} />
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {risk ? <Risk>{risk}</Risk> : null}
          <OverrideHelp reading={reading} />
          <Facts rows={detailFacts(path, reading, locale, canEdit, null)} />
          {canEdit ? (
            <RowActions
              name={name}
              path={path}
              changed={reading.changed}
              isSet={false}
              defaultText={null}
              onReset={() => {
                if (block === 'storage') forgetDatabaseUrls();
                const filed = getConfigValue(data.file_config, block);
                onChange(
                  (filed === undefined
                    ? unsetConfigValue(value, block)
                    : setConfigValue(
                        value,
                        block,
                        cloneJson(filed),
                      )) as JsonObject,
                );
              }}
            />
          ) : null}
        </>
      }
    />
  );
}

function JobRow({ row }: { row: Extract<SettingRow, { kind: 'job' }> }) {
  const { data, value, issues, canEdit, isOpen, setOpen, onChange } =
    useSettings();
  const { typing, setTyping } = useSettings();
  const { effective: locale } = useLocale();
  const errorId = useId();
  const { path } = row;
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const jobSchema = schemaAtPath(data.schema, path);
  const fields = Object.entries(
    jobSchema ? objectProperties(data.schema, jobSchema) : {},
  )
    .map(([field, schema]) => {
      const fieldPath = `${path}.${field}`;
      const info = scalarInfo(
        data.schema,
        resolveConfigSchema(data.schema, schema),
      );
      const fieldReading = readSetting(data, value, fieldPath);
      const error = fieldReading.changed
        ? localError(fieldPath, info, fieldReading.draft, locale)
        : null;
      return { field, path: fieldPath, info, reading: fieldReading, error };
    })
    .sort(
      (left, right) =>
        Object.keys(JOB_FIELD_LABELS).indexOf(left.field) -
        Object.keys(JOB_FIELD_LABELS).indexOf(right.field),
    );
  const reported = issues.filter((issue) => pathContains(path, issue.path));
  const messages = [
    ...fields.flatMap(({ field, path: fieldPath, error }) =>
      error && typing !== fieldPath
        ? [
            {
              text: `${JOB_FIELD_LABELS[field] ?? configKeyLabel(field)}: ${error}`,
              error: true,
            },
          ]
        : [],
    ),
    ...toMessages(reported),
  ];
  const by = (field: string) => fields.find((entry) => entry.field === field);
  const summarize = (pick: (reading: SettingReading) => unknown) => {
    const enabled = by('enabled');
    const interval = by('interval_secs');
    const every = interval
      ? formatInterval(interval.path, pick(interval.reading), locale)
      : null;
    if (enabled && pick(enabled.reading) !== true) return 'Off';
    return every ?? 'On';
  };
  const { override } = reading;
  const summary = summarize((entry) =>
    override && !reading.changed ? entry.running : entry.shown,
  );
  const running = summarize((entry) => entry.running);
  const before = summarize((entry) => entry.file ?? entry.fallback);
  const timing = override
    ? `set by ${overrideSource(override)}`
    : reading.changed
      ? before === summary
        ? 'timing changed'
        : `was ${before.replace(/^Every/, 'every')}`
      : fields.some((entry) => entry.reading.awaitingRestart)
        ? running === summary
          ? 'timing applies after a restart'
          : `running ${running.replace(/^Every/, 'every')} until restart`
        : reading.isDefault
          ? 'default'
          : null;
  const unknown = !row.known;
  const note = [unknown ? 'unknown key' : null, timing]
    .filter((part) => part !== null)
    .join(', ');
  const done = () => {
    setTyping(null);
    const broken = fields.find((entry) => entry.error !== null);
    if (broken) focusField(broken.path);
    else setOpen(path, false);
  };
  const editing = canEdit && isOpen(path);
  return (
    <ValueRow
      label={name}
      value={
        <RowValue note={note} messages={messages}>
          <span className={cx(summary === 'Off' && 'text-text-muted')}>
            {summary}
          </span>
        </RowValue>
      }
      help={
        unknown
          ? 'Not a built-in job. The check fails until you remove or rename it.'
          : text?.help
      }
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path} onDone={done}>
            <div className="grid max-w-form grid-cols-1 gap-x-3 gap-y-2 @md:grid-cols-[7.75rem_minmax(0,1fr)] @md:items-center">
              {fields.map((entry) => {
                const label =
                  JOB_FIELD_LABELS[entry.field] ?? configKeyLabel(entry.field);
                const fieldId = `${errorId}-${entry.field}`;
                return (
                  <div key={entry.field} className="contents">
                    <label
                      htmlFor={fieldId}
                      className="text-label text-text-muted"
                    >
                      {label}
                    </label>
                    <ScalarEditor
                      id={fieldId}
                      label={`${name}, ${label.toLowerCase()}`}
                      path={entry.path}
                      info={entry.info}
                      value={entry.reading.draft}
                      fallback={entry.reading.fallback}
                      invalid={entry.error !== null && typing !== entry.path}
                      describedBy={messages.length > 0 ? errorId : undefined}
                      onChange={(next) => {
                        if (entry.info.type === 'number') setTyping(entry.path);
                        onChange(
                          withValue(value, entry.path, entry.reading, next),
                        );
                      }}
                    />
                  </div>
                );
              })}
            </div>
            {note ? (
              <p className="mt-2 text-caption text-text-faint">{note}</p>
            ) : null}
            <div role="status" className="mt-1">
              <IssueText id={errorId} messages={messages} />
            </div>
          </EditorFrame>
        ) : null
      }
      details={
        <>
          <OverrideHelp reading={reading} />
          <Facts
            rows={[
              { label: 'Config key', value: <ConfigKey path={path} /> },
              ...(canEdit || reading.fallback === undefined
                ? []
                : [
                    {
                      label: 'Default',
                      value: summarize((entry) => entry.fallback),
                    },
                  ]),
              ...(override
                ? [
                    { label: 'In the file', value: before },
                    { label: 'Running', value: running },
                  ]
                : []),
            ]}
          />
          {canEdit ? (
            <RowActions
              name={name}
              path={path}
              changed={reading.changed}
              isSet={
                !reading.isDefault &&
                (reading.fallback === undefined ||
                  fields.some(
                    (entry) =>
                      !isSameJson(entry.reading.shown, entry.reading.fallback),
                  ))
              }
              defaultText={
                reading.fallback === undefined
                  ? null
                  : summarize((entry) => entry.fallback).replace(
                      /^Every/,
                      'every',
                    )
              }
              onDone={done}
              onReset={() =>
                onChange(
                  (reading.file === undefined
                    ? unsetConfigValue(value, path)
                    : setConfigValue(
                        value,
                        path,
                        cloneJson(reading.file),
                      )) as JsonObject,
                )
              }
              onUnset={() =>
                onChange(unsetConfigValue(value, path) as JsonObject)
              }
            />
          ) : null}
        </>
      }
    />
  );
}

/** A pressed button left the row with its reason; the row keeps the keyboard. */
function focusRow(button: HTMLElement) {
  button
    .closest('[data-config-path]')
    ?.querySelector<HTMLElement>('button')
    ?.focus();
}

/** Objects that have their own page; the file may still carry some. */
function ListRow({ path }: { path: string }) {
  const { data, value, issues, canEdit, isOpen, setOpen, onChange } =
    useSettings();
  const { effective: locale } = useLocale();
  const errorId = useId();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const items = withoutHiddenUrls(reading.shown);
  // A restored version left these out. A field stays while one types in it.
  const hidden = hiddenUrlPaths(reading.draft);
  const [asked, setAsked] = useState<readonly ConfigPath[]>(hidden);
  const added = hidden.filter(
    (path) => !asked.some((known) => isSameJson(known, path)),
  );
  if (added.length > 0) setAsked([...asked, ...added]);
  const fields = reading.changed
    ? asked
        .map((entry) => [...parseConfigPath(path), ...entry])
        .filter((entry) => getConfigValue(value, entry) !== undefined)
    : [];
  const messages = [
    ...(hidden.length > 0 ? [{ text: 'Enter a value.', error: true }] : []),
    ...toMessages(issues.filter((issue) => pathContains(path, issue.path))),
  ];
  const count = Array.isArray(items)
    ? items.length
    : isJsonObject(items)
      ? Object.keys(items).length
      : 0;
  const note = valueNote(path, reading, locale);
  return (
    <ValueRow
      label={name}
      value={
        <RowValue
          faint={count === 0}
          note={note === 'default' ? null : note}
          messages={messages}
        >
          {count === 0 ? 'None' : count}
        </RowValue>
      }
      help={text?.help}
      editLabel={`Edit ${name}`}
      onEdit={
        canEdit && fields.length > 0 ? () => setOpen(path, true) : undefined
      }
      editor={
        canEdit && fields.length > 0 && isOpen(path) ? (
          <EditorFrame path={path}>
            <div className="flex max-w-form flex-col gap-3">
              {fields.map((entry) => {
                const key = configPathToString(entry);
                const current = getConfigValue(value, entry);
                const missing = current === HIDDEN_URL_MARKER;
                return (
                  <div key={key} className="flex flex-col gap-1">
                    <ConfigKey path={key} />
                    <Input
                      type="text"
                      autoComplete="off"
                      spellCheck={false}
                      data-field-path={key}
                      aria-label={key}
                      aria-invalid={missing || undefined}
                      aria-describedby={missing ? errorId : undefined}
                      className={INPUT_CLASS}
                      value={missing ? '' : String(current)}
                      onChange={(event) =>
                        onChange(
                          setConfigValue(
                            value,
                            entry,
                            event.currentTarget.value.trim() ||
                              HIDDEN_URL_MARKER,
                          ) as JsonObject,
                        )
                      }
                    />
                  </div>
                );
              })}
            </div>
            <div role="status" className="pt-1.5 empty:hidden">
              <IssueText id={errorId} messages={messages} />
            </div>
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {path.startsWith('federation.') ? (
            <p>
              Added to the ones on the{' '}
              <Link to="/federation" className={INLINE_LINK_CLASS}>
                Federation page
              </Link>{' '}
              at startup.
            </p>
          ) : null}
          {count > 0 ? (
            <CodeBlock
              label="In the file"
              code={JSON.stringify(items, null, 2)}
            />
          ) : null}
          <Facts
            rows={[{ label: 'Config key', value: <ConfigKey path={path} /> }]}
          />
          {canEdit && (reading.changed || !reading.isDefault) ? (
            <div className="-ml-3 flex flex-wrap gap-1">
              {fields.length > 0 && isOpen(path) ? (
                <Button
                  variant="ghost"
                  aria-label={`Done with ${name}`}
                  onClick={() => setOpen(path, false)}
                >
                  Done
                </Button>
              ) : null}
              {reading.changed ? (
                <Button
                  variant="ghost"
                  aria-label={`Undo change to ${name}`}
                  onClick={(event) => {
                    focusRow(event.currentTarget);
                    onChange(
                      (reading.file === undefined
                        ? unsetConfigValue(value, path)
                        : setConfigValue(
                            value,
                            path,
                            cloneJson(reading.file),
                          )) as JsonObject,
                    );
                  }}
                >
                  Undo change
                </Button>
              ) : null}
              {reading.isDefault ? null : (
                <Button
                  variant="ghost"
                  aria-label={`Remove ${name} from file`}
                  onClick={(event) => {
                    focusRow(event.currentTarget);
                    onChange(unsetConfigValue(value, path) as JsonObject);
                  }}
                >
                  Remove from file
                </Button>
              )}
            </div>
          ) : null}
        </>
      }
    />
  );
}

function WifRow({ path }: { path: string }) {
  const { data } = useSettings();
  const enabled = getConfigValue(data.effective_config, `${path}.enabled`);
  return (
    <ValueRow
      label="Workload identity"
      value={enabled === true ? 'On' : 'Off'}
      note="set at deployment"
      editLabel="Edit workload identity"
      details={
        <>
          <p>Set in cc-lb.toml or the Helm values.</p>
          <Facts
            rows={[{ label: 'Config key', value: <ConfigKey path={path} /> }]}
          />
        </>
      }
    />
  );
}

/** One setting of the config file, whatever its shape. */
export function SettingRowView({
  row,
}: {
  row: Exclude<SettingRow, { kind: 'providers' }>;
}) {
  const { value, replacements, generation, canEdit } = useSettings();
  const { isOpen, setOpen, setTyping, onChange } = useSettings();
  const { path } = row;
  // Another choice replaces its whole block.
  const block = row.kind === 'choice' ? row.block : path;
  const open = canEdit && isOpen(path);
  const [opened, setOpened] = useState<{
    generation: number;
    value: unknown;
    secrets: Partial<typeof replacements>;
  } | null>(null);
  if (open && opened?.generation !== generation)
    setOpened({
      generation,
      value: getConfigValue(value, block),
      secrets: Object.fromEntries(
        SECRET_PATHS.filter((secret) => pathContains(block, secret)).map(
          (secret) => [secret, replacements[secret]],
        ),
      ),
    });
  if (!open && opened) setOpened(null);
  /** What this row itself edits; other rows edit the rest of the block. */
  const own = (source: unknown) => {
    if (row.kind === 'block') return isJsonObject(source);
    if (row.kind === 'choice' && isJsonObject(source))
      return source[path.slice(block.length + 1)];
    return source;
  };
  const changed = () =>
    opened !== null &&
    (!isSameJson(
      own(getConfigValue(value, block)) ?? null,
      own(opened.value) ?? null,
    ) ||
      (isSecretPath(path) && replacements[path] !== opened.secrets[path]));
  const content = () => {
    switch (row.kind) {
      case 'value':
        return isSecretPath(row.path) ? (
          <SecretRow path={row.path} />
        ) : (
          <ScalarRow row={row} />
        );
      case 'block':
        return <BlockRow path={row.path} />;
      case 'choice':
        return <ChoiceRow row={row} />;
      case 'job':
        return <JobRow row={row} />;
      case 'list':
        return <ListRow path={row.path} />;
      case 'wif':
        return <WifRow path={row.path} />;
    }
  };
  return (
    <RowEscape
      data-config-path={path}
      data-testid="config-setting"
      open={open}
      subject={configSettingName(path)}
      changed={changed}
      onRestore={() => {
        if (!opened) return;
        onChange(
          (opened.value === undefined
            ? unsetConfigValue(value, block)
            : setConfigValue(value, block, opened.value)) as JsonObject,
        );
        restoreSecrets(opened.secrets);
      }}
      onClose={() => {
        setTyping(null);
        setOpen(path, false);
      }}
    >
      <RenewOpened value={() => setOpened(null)}>{content()}</RenewOpened>
    </RowEscape>
  );
}
