import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ChevronDown, TriangleAlert } from 'lucide-react';
import { type ReactNode, useId, useState } from 'react';
import type { ConfigValidationIssue } from '../../lib/api';
import {
  ANTIGRAVITY_CLIENT_SECRET_PATH,
  type ConfigEditorLeafKind,
  classifyConfigLeaf,
  configKeyLabel,
  configSettingName,
  configSettingText,
  getConfigValue,
  recurringJobMetadata,
  resolveConfigFieldGuidance,
  resolveConfigSchema,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import { useLocale } from '../../lib/locale';
import { CodeBlock } from '../kit/CopyField';
import { ValueRow } from '../kit/ValueRow';
import { Button, cx, INPUT_CLASS } from '../ui/primitives';
import { Select } from '../ui/Select';
import { forgetDatabaseUrls, replaceSecret } from './draftStore';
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
  formatSetting,
  isSecretPath,
  localError,
  overrideSource,
  pathContains,
  readSetting,
  type SecretPath,
  type SettingReading,
  type SettingRow,
  scalarInfo,
  schemaAtPath,
  settingRisk,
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

function toMessages(issues: readonly ConfigValidationIssue[]) {
  return issues.map((issue) => ({
    text: issue.message,
    error: issue.severity === 'error',
  }));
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
      return 'host:port, for example 0.0.0.0:8080 or [::]:8080';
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

/** The pressed button disappears with its reason; the keyboard stays here. */
function keepFocus(button: HTMLElement) {
  const row = button.closest('[data-config-path]');
  (
    row?.querySelector<HTMLElement>('[data-row-done]') ??
    row?.querySelector<HTMLElement>('[data-field-path]')
  )?.focus();
}

/** Buttons of an opened row. Enter does what Done does. */
function RowActions({
  name,
  path,
  changed,
  isSet,
  hasDefault,
  onDone,
  onReset,
  onUnset,
}: {
  name: string;
  path: string;
  changed: boolean;
  isSet: boolean;
  hasDefault: boolean;
  /** Closes the row; given when something may keep it open. */
  onDone?: () => void;
  onReset: () => void;
  onUnset?: () => void;
}) {
  const { form, setOpen } = useSettings();
  if (form && !changed && !isSet) return null;
  return (
    <div className={cx('flex flex-wrap items-center gap-1', !form && '-ml-3')}>
      {form ? null : (
        <Button
          variant="ghost"
          className="!text-text"
          aria-label={`Done with ${name}`}
          data-row-done=""
          onClick={onDone ?? (() => setOpen(path, false))}
        >
          Done
        </Button>
      )}
      {changed ? (
        <Button
          variant="ghost"
          aria-label={`Undo change to ${name}`}
          onClick={(event) => {
            onReset();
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
            hasDefault ? `Use default for ${name}` : `Remove ${name} from file`
          }
          onClick={(event) => {
            onUnset();
            keepFocus(event.currentTarget);
          }}
        >
          {hasDefault ? 'Use default' : 'Remove from file'}
        </Button>
      ) : null}
    </div>
  );
}

function RowFooter({ children }: { children: ReactNode }) {
  const { form } = useSettings();
  return (
    <div
      className={
        form ? '-ml-3 flex flex-wrap items-center gap-1' : 'flex flex-col gap-2'
      }
    >
      {children}
    </div>
  );
}

/** Help and facts: open in a row being edited, on demand in the form. */
function RowDetails({ name, children }: { name: string; children: ReactNode }) {
  const { form } = useSettings();
  const [open, setOpen] = useState(false);
  const id = useId();
  if (!form) return children;
  return (
    <>
      <Button
        variant="ghost"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-label={`${name}, details`}
        iconRight={
          <ChevronDown
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'transition-transform motion-reduce:transition-none',
              open && 'rotate-180',
            )}
          />
        }
        onClick={() => setOpen((shown) => !shown)}
      >
        Details
      </Button>
      {open ? (
        <div id={id} className="order-last basis-full pb-1 pl-3">
          {children}
        </div>
      ) : null}
    </>
  );
}

/**
 * Keeps typing simple in an opened row: Enter closes it, Escape puts back what
 * was there when it opened.
 */
function EditorFrame({
  path,
  onDone,
  children,
}: {
  path: string;
  onDone?: () => void;
  children: ReactNode;
}) {
  const { form, value, setOpen, setTyping, leaveField, onChange } =
    useSettings();
  const [opened] = useState(() => getConfigValue(value, path));
  return (
    <div
      onBlur={leaveField}
      onKeyDown={(event) => {
        if (
          form ||
          event.defaultPrevented ||
          !(event.target instanceof HTMLInputElement) ||
          !event.currentTarget.contains(event.target)
        )
          return;
        if (event.key === 'Enter' && event.target.type !== 'checkbox') {
          event.preventDefault();
          if (onDone) onDone();
          else setOpen(path, false);
        }
        if (event.key === 'Escape') {
          event.preventDefault();
          onChange(
            (opened === undefined
              ? unsetConfigValue(value, path)
              : setConfigValue(value, path, opened)) as JsonObject,
          );
          if (isSecretPath(path)) replaceSecret(path, null);
          setTyping(null);
          setOpen(path, false);
        }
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

function detailFacts(
  path: string,
  reading: SettingReading,
  locale: string,
  format: { label: string; value: string } | null,
) {
  const facts: { label: string; value: ReactNode }[] = [
    { label: 'Config key', value: <ConfigKey path={path} /> },
  ];
  if (format) facts.push(format);
  if (reading.fallback !== undefined && !reading.isDefault)
    facts.push({
      label: 'Default',
      value: formatSetting(path, reading.fallback, locale),
    });
  if (reading.override || reading.awaitingRestart)
    facts.push(
      {
        label: 'In the file',
        value:
          reading.file === undefined
            ? 'Not set'
            : formatSetting(path, reading.file, locale),
      },
      {
        label: 'Running',
        value:
          reading.running === undefined
            ? 'Not set'
            : formatSetting(path, reading.running, locale),
      },
    );
  return facts;
}

function ScalarRow({ row }: { row: Extract<SettingRow, { kind: 'value' }> }) {
  const settings = useSettings();
  const { data, value, canEdit, form, isOpen, setOpen, onChange } = settings;
  const { typing, setTyping } = settings;
  const { effective: locale } = useLocale();
  const errorId = useId();
  const { path, leaf } = row;
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const info = scalarInfo(data.schema, leaf.schema);
  const reading = readSetting(data, value, path);
  const guidance = resolveConfigFieldGuidance(
    path,
    info.description,
    leaf.kind,
  );
  const risk = settingRisk(path, reading.draft);
  const problem = reading.changed
    ? localError(path, info, reading.draft, locale)
    : null;
  const local = typing === path ? null : problem;
  const messages = [
    ...(local ? [{ text: local, error: true }] : []),
    ...toMessages(leaf.issues),
  ];
  const invalid = messages.some((message) => message.error);
  const shown =
    reading.override && !reading.changed ? reading.running : reading.shown;
  const note = leaf.unknown
    ? reading.changed
      ? 'unknown key, changed'
      : 'unknown key'
    : valueNote(path, reading, locale);
  const write = (next: unknown) => {
    if (typeof next === 'string' || info.type === 'number') setTyping(path);
    onChange(withValue(value, path, reading, next));
  };
  const done = () => {
    setTyping(null);
    if (problem) focusField(path);
    else setOpen(path, false);
  };
  const range =
    info.type === 'number' &&
    (info.minimum !== undefined || info.maximum !== undefined)
      ? info.minimum !== undefined && info.maximum !== undefined
        ? `${formatSetting(path, info.minimum, locale)} to ${formatSetting(path, info.maximum, locale)}`
        : info.minimum !== undefined
          ? `${formatSetting(path, info.minimum, locale)} or more`
          : `Up to ${formatSetting(path, info.maximum, locale)}`
      : undefined;
  const format = formatHint(path, leaf.kind);
  const facts = detailFacts(
    path,
    reading,
    locale,
    range
      ? { label: 'Allowed', value: range }
      : format
        ? { label: 'Format', value: format }
        : null,
  );
  if (guidance.lower) facts.push({ label: 'Lower', value: guidance.lower });
  if (guidance.higher) facts.push({ label: 'Higher', value: guidance.higher });
  if (guidance.enabled)
    facts.push({
      label: text?.inverted ? 'Off' : 'On',
      value: guidance.enabled,
    });
  if (guidance.disabled)
    facts.push({
      label: text?.inverted ? 'On' : 'Off',
      value: guidance.disabled,
    });
  // The advice for an inverted key names the raw value.
  if (guidance.recommendation && !text?.inverted)
    facts.push({ label: 'Advice', value: guidance.recommendation });
  const editable = canEdit && info.type !== 'unknown';
  const editing = editable && (form || isOpen(path));
  return (
    <ValueRow
      label={name}
      value={
        <RowValue faint={shown === undefined} note={note} messages={messages}>
          {formatSetting(path, shown, locale)}
        </RowValue>
      }
      // An error takes the place right under the field; the note follows it.
      note={editing && messages.length === 0 ? note : null}
      help={
        <>
          {editing ? (
            <div role="status" className="pb-1 empty:hidden">
              <IssueText id={errorId} messages={messages} />
            </div>
          ) : null}
          {editing && messages.length > 0 && note ? (
            <p className="pb-1 text-caption text-text-faint">{note}</p>
          ) : null}
          {text?.help ?? guidance.description}
        </>
      }
      editLabel={`Edit ${name}`}
      onEdit={editable ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path} onDone={done}>
            <ScalarEditor
              label={name}
              path={path}
              info={info}
              value={reading.draft}
              fallback={reading.fallback}
              invalid={invalid}
              describedBy={messages.length > 0 ? errorId : undefined}
              onChange={write}
            />
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {risk ? <Risk>{risk}</Risk> : null}
          <OverrideHelp reading={reading} />
          <RowFooter>
            <RowDetails name={name}>
              <Facts rows={facts} />
            </RowDetails>
            {canEdit ? (
              <RowActions
                name={name}
                path={path}
                changed={reading.changed}
                isSet={!reading.isDefault}
                hasDefault={reading.fallback !== undefined}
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
          </RowFooter>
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
    form,
    isOpen,
    setOpen,
    onChange,
  } = useSettings();
  const errorId = useId();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const replacement = replacements[path];
  const format = formatHint(path, 'string');
  const word = path === ANTIGRAVITY_CLIENT_SECRET_PATH ? 'secret' : 'URL';
  const stored = reading.draft !== undefined;
  const messages = toMessages(issues.filter((issue) => issue.path === path));
  const risk = settingRisk(path);
  const guidance = resolveConfigFieldGuidance(path, undefined, 'string');
  const state =
    replacement !== null
      ? `New ${word} typed, not shown`
      : stored
        ? 'Stored, not shown'
        : reading.override
          ? `Set by ${overrideSource(reading.override)}`
          : `No ${word} stored`;
  const removed = !stored && reading.file !== undefined;
  const editing = canEdit && (form || isOpen(path));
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
      help={text?.help ?? guidance.description}
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path}>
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
              className={cx(INPUT_CLASS, 'max-w-md')}
              placeholder={
                stored ? `New ${word}, replaces the stored one` : `New ${word}`
              }
              value={replacement ?? ''}
              onChange={(event) =>
                replaceSecret(path, event.currentTarget.value || null)
              }
            />
            <IssueText id={errorId} messages={messages} />
          </EditorFrame>
        ) : null
      }
      details={
        <>
          {risk ? <Risk>{risk}</Risk> : null}
          <RowFooter>
            <RowDetails name={name}>
              <Facts
                rows={[
                  { label: 'Config key', value: <ConfigKey path={path} /> },
                  ...(format ? [{ label: 'Format', value: format }] : []),
                ]}
              />
            </RowDetails>
            {canEdit ? (
              <RowActions
                name={name}
                path={path}
                changed={replacement !== null || reading.changed}
                isSet={stored}
                hasDefault={false}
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
          </RowFooter>
        </>
      }
    />
  );
}

/** An optional block such as TLS: on and off, its settings are rows below. */
function BlockRow({ path }: { path: string }) {
  const { data, value, issues, canEdit, form, isOpen, setOpen, onChange } =
    useSettings();
  const { effective: locale } = useLocale();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const on = isJsonObject(reading.draft);
  const wasOn = isJsonObject(reading.file);
  const messages = toMessages(issues.filter((issue) => issue.path === path));
  const editing = canEdit && (form || isOpen(path));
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
      note={editing ? note : null}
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
          <RowFooter>
            <RowDetails name={name}>
              <Facts
                rows={[
                  { label: 'Config key', value: <ConfigKey path={path} /> },
                  ...(reading.override
                    ? [
                        {
                          label: 'Running',
                          value: formatSetting(path, reading.running, locale),
                        },
                      ]
                    : []),
                ]}
              />
            </RowDetails>
            {canEdit ? (
              <RowActions
                name={name}
                path={path}
                changed={on !== wasOn}
                isSet={false}
                hasDefault={false}
                onReset={() =>
                  onChange(
                    (wasOn
                      ? setConfigValue(value, path, cloneJson(reading.file))
                      : unsetConfigValue(value, path)) as JsonObject,
                  )
                }
              />
            ) : null}
          </RowFooter>
        </>
      }
    />
  );
}

/** The choice between alternatives; the others' settings leave the file. */
function ChoiceRow({ row }: { row: Extract<SettingRow, { kind: 'choice' }> }) {
  const { data, value, issues, canEdit, form, isOpen, setOpen, onChange } =
    useSettings();
  const { effective: locale } = useLocale();
  const { path, block, variants } = row;
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const risk = settingRisk(path);
  const messages = toMessages(issues.filter((issue) => issue.path === path));
  const editing = canEdit && (form || isOpen(path));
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
      note={editing ? valueNote(path, reading, locale) : null}
      help={text?.help}
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path}>
            <Select
              className="w-full max-w-xs"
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
          <RowFooter>
            <RowDetails name={name}>
              <Facts rows={detailFacts(path, reading, locale, null)} />
            </RowDetails>
            {canEdit ? (
              <RowActions
                name={name}
                path={path}
                changed={reading.changed}
                isSet={false}
                hasDefault={false}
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
          </RowFooter>
        </>
      }
    />
  );
}

const JOB_FIELD_LABELS: Record<string, string> = {
  enabled: 'Runs',
  interval_secs: 'Every',
  jitter_secs: 'Random delay up to',
};

function JobRow({ row }: { row: Extract<SettingRow, { kind: 'job' }> }) {
  const { data, value, issues, canEdit, form, isOpen, setOpen, onChange } =
    useSettings();
  const { typing, setTyping } = useSettings();
  const { effective: locale } = useLocale();
  const errorId = useId();
  const { path } = row;
  const key = path.slice(path.lastIndexOf('.') + 1);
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
      ? formatSetting(interval.path, pick(interval.reading), locale)
      : null;
    if (enabled && pick(enabled.reading) !== true) return 'Off';
    return every ? `Every ${every}` : 'On';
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
  const unknown = !row.known && !recurringJobMetadata(key);
  const note = [unknown ? 'unknown key' : null, timing]
    .filter((part) => part !== null)
    .join(', ');
  const done = () => {
    setTyping(null);
    const broken = fields.find((entry) => entry.error !== null);
    if (broken) focusField(broken.path);
    else setOpen(path, false);
  };
  const editing = canEdit && (form || isOpen(path));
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
        text?.help ??
        recurringJobMetadata(key)?.purpose ??
        'cc-lb does not know this job.'
      }
      editLabel={`Edit ${name}`}
      onEdit={canEdit ? () => setOpen(path, true) : undefined}
      editor={
        editing ? (
          <EditorFrame path={path} onDone={done}>
            <div className="grid max-w-md grid-cols-1 gap-x-3 gap-y-2 @md:grid-cols-[7.75rem_minmax(0,1fr)] @md:items-center">
              {fields.map((entry) => {
                const label =
                  JOB_FIELD_LABELS[entry.field] ?? configKeyLabel(entry.field);
                return (
                  <div key={entry.field} className="contents">
                    <span className="text-label text-text-muted">{label}</span>
                    <ScalarEditor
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
          <RowFooter>
            <RowDetails name={name}>
              <Facts
                rows={[
                  { label: 'Config key', value: <ConfigKey path={path} /> },
                  ...(reading.fallback === undefined
                    ? []
                    : [
                        {
                          label: 'Default',
                          value: summarize((entry) => entry.fallback),
                        },
                      ]),
                  ...(reading.changed || override
                    ? [
                        { label: 'In the file', value: before },
                        { label: 'Running', value: running },
                      ]
                    : []),
                  ...(by('interval_secs')
                    ? [
                        {
                          label: 'More often',
                          value:
                            'Fresher results, more database and provider load.',
                        },
                      ]
                    : []),
                ]}
              />
            </RowDetails>
            {canEdit ? (
              <RowActions
                name={name}
                path={path}
                changed={reading.changed}
                isSet={!reading.isDefault}
                hasDefault={reading.fallback !== undefined}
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
          </RowFooter>
        </>
      }
    />
  );
}

/** Objects that have their own page; the file may still carry some. */
function ListRow({ path }: { path: string }) {
  const { data, value, issues, canEdit, onChange } = useSettings();
  const { effective: locale } = useLocale();
  const name = configSettingName(path);
  const { text } = configSettingText(path);
  const reading = readSetting(data, value, path);
  const items = reading.shown;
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
          messages={toMessages(
            issues.filter((issue) => pathContains(path, issue.path)),
          )}
        >
          {count === 0 ? 'None' : count}
        </RowValue>
      }
      help={text?.help}
      editLabel={`Edit ${name}`}
      details={
        <>
          {path.startsWith('federation.') ? (
            <p>
              Add and change them on the{' '}
              <Link to="/federation" className={INLINE_LINK_CLASS}>
                Federation page
              </Link>
              . Entries in the file are edited in the file itself.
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
              {reading.changed ? (
                <Button
                  variant="ghost"
                  aria-label={`Undo change to ${name}`}
                  onClick={() =>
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
                >
                  Undo change
                </Button>
              ) : null}
              {reading.isDefault ? null : (
                <Button
                  variant="ghost"
                  aria-label={`Remove ${name} from file`}
                  onClick={() =>
                    onChange(unsetConfigValue(value, path) as JsonObject)
                  }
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
      help="Lets upstreams sign in to a provider with this deployment’s own identity instead of a stored key."
      editLabel="Edit workload identity"
      details={
        <>
          <p>
            Declared in cc-lb.toml or Helm values and applied on restart. It
            cannot be changed here.{' '}
            <Link
              to="/settings"
              search={{ category: 'credentials' }}
              hash="workload-identities"
              className={INLINE_LINK_CLASS}
            >
              View workload identities
            </Link>
          </p>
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
    <div data-config-path={row.path} data-testid="config-setting">
      {content()}
    </div>
  );
}
