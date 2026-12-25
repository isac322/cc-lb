import { Input } from '@ui-sdk/react/input';
import { ChevronDown, ChevronUp, Plus, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import {
  type ConfigSettingText,
  classifyConfigLeaf,
  configKeyLabel,
  configSettingText,
} from '../../lib/configEditorModel';
import { useLocale } from '../../lib/locale';
import {
  Button,
  cx,
  IconButton,
  INPUT_CLASS,
  ToggleSwitch,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import { isSameJson } from './schema';
import {
  naturalUnit,
  type ScalarInfo,
  UNIT_OPTIONS,
  type UnitOption,
} from './settingRows';

const NO_UNITS: readonly UnitOption[] = [
  { value: 'count', label: '', factor: 1 },
];

export interface EditorProps {
  /** Accessible name, also when several editors share one row. */
  label: string;
  /** For a visible `<label>` beside the field. */
  id?: string;
  path: string;
  info: ScalarInfo;
  /** The draft's value; undefined when the setting is left out. */
  value: unknown;
  /** Used, and shown, while the setting is left out. */
  fallback: unknown;
  invalid: boolean;
  describedBy?: string;
  /** Emptied, a text goes back to its default instead of being empty. */
  emptyIsDefault?: boolean;
  /** Undefined leaves the setting out of the file. */
  onChange: (next: unknown) => void;
}

/**
 * Reads a typed number the way the page writes numbers: "1,000" where that
 * means a thousand, and "1.5" everywhere it can mean nothing else.
 */
export function parseAmount(text: string, locale: string): number {
  const separator = (type: 'group' | 'decimal') =>
    new Intl.NumberFormat(locale, { useGrouping: true })
      .formatToParts(1_234_567.5)
      .find((part) => part.type === type)?.value;
  // Keyboards have an ordinary space and apostrophe; the format has others.
  const typeable = (written: string) =>
    written.replace(/\s/g, ' ').replace(/’/g, "'");
  const plain = typeable(text.trim());
  const group = typeable(separator('group') ?? '');
  const decimal = separator('decimal') ?? '.';
  const [whole = '', ...fraction] = plain.split(decimal);
  if (group && whole.includes(group) && fraction.length <= 1) {
    const [first = '', ...rest] = whole.split(group);
    if (
      /^-?\d{1,3}$/.test(first) &&
      rest.every((digits) => /^\d{2,3}$/.test(digits)) &&
      rest.at(-1)?.length === 3
    )
      return Number(
        [first, ...rest].join('') +
          fraction.map((digits) => `.${digits}`).join(''),
      );
  }
  return Number(plain.replace(decimal, '.'));
}

function NumberEditor({
  label,
  id,
  path,
  value,
  fallback,
  invalid,
  describedBy,
  onChange,
}: EditorProps) {
  const { effective: locale } = useLocale();
  const { unit } = classifyConfigLeaf(path, 'integer');
  const units = unit ? UNIT_OPTIONS[unit] : NO_UNITS;
  const [typed, setTyped] = useState<{ text: string; unit: UnitOption } | null>(
    null,
  );
  // Text that is not a number goes into the draft as it is, so that the check
  // can name it instead of the edit silently disappearing.
  const read = (text: string, scale: UnitOption): unknown => {
    const trimmed = text.trim();
    if (trimmed === '') return undefined;
    const amount = parseAmount(trimmed, locale);
    return Number.isFinite(amount)
      ? Number((amount * scale.factor).toFixed(6))
      : trimmed;
  };
  const shown = value ?? fallback;
  const natural =
    (typeof shown === 'number' ? naturalUnit(shown, units) : units[0]) ??
    NO_UNITS[0];
  const active =
    typed && read(typed.text, typed.unit) === (value ?? undefined)
      ? typed
      : {
          text:
            typeof shown === 'number' && natural
              ? new Intl.NumberFormat(locale, {
                  maximumFractionDigits: 20,
                  numberingSystem: 'latn',
                  useGrouping: false,
                }).format(shown / natural.factor)
              : typeof shown === 'string'
                ? shown
                : '',
          unit: natural ?? { value: '', label: '', factor: 1 },
        };
  const apply = (text: string, scale: UnitOption) => {
    setTyped({ text, unit: scale });
    onChange(read(text, scale));
  };
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Input
        type="text"
        inputMode="decimal"
        autoComplete="off"
        id={id}
        data-field-path={path}
        aria-label={label}
        aria-invalid={invalid || undefined}
        aria-describedby={describedBy}
        className={cx(INPUT_CLASS, '!w-32 max-w-full min-w-20 tabular-nums')}
        value={active.text}
        onChange={(event) => apply(event.currentTarget.value, active.unit)}
      />
      {units.length > 1 ? (
        <Select
          className="!w-32 max-w-full min-w-0"
          aria-label={`${label}, unit`}
          value={active.unit.value}
          options={units.map((option) => ({
            value: option.value,
            label: option.label,
          }))}
          onChange={(next) => {
            const scale = units.find((option) => option.value === next);
            if (scale) apply(active.text, scale);
          }}
        />
      ) : unit ? (
        <span className="shrink-0 text-body text-text-muted">
          {active.unit.label}
        </span>
      ) : null}
    </div>
  );
}

type ListControl = 'field' | 'up' | 'down';

function ListEditor({
  label,
  id,
  path,
  value,
  fallback,
  invalid,
  describedBy,
  onChange,
}: EditorProps) {
  const shown = value ?? fallback;
  const stored = Array.isArray(shown)
    ? shown.filter((item): item is string => typeof item === 'string')
    : [];
  // Items without text are only on screen; the setting never holds them.
  const [typed, setTyped] = useState<readonly string[] | null>(null);
  const filled = (list: readonly string[]) =>
    list.map((item) => item.trim()).filter(Boolean);
  const items = typed && isSameJson(filled(typed), stored) ? typed : stored;
  const rootRef = useRef<HTMLDivElement>(null);
  const focusNext = useRef<{ index: number; control: ListControl } | null>(
    null,
  );
  useEffect(() => {
    const target = focusNext.current;
    focusNext.current = null;
    if (!target) return;
    const row = rootRef.current?.children[target.index] as
      | HTMLElement
      | undefined;
    const control = (name: ListControl) =>
      row?.querySelector<HTMLElement>(`[data-list-control="${name}"]`);
    const wanted = control(target.control);
    // At the end of the list the same button is unavailable.
    (wanted?.matches(':disabled')
      ? control(target.control === 'up' ? 'down' : 'up')
      : (wanted ?? row)
    )?.focus();
  });
  const write = (
    next: readonly string[],
    focus?: { index: number; control: ListControl },
  ) => {
    focusNext.current = focus ?? null;
    setTyped(next);
    onChange(filled(next));
  };
  const swap = (from: number, to: number) => {
    const next = [...items];
    [next[from], next[to]] = [items[to] as string, items[from] as string];
    write(next, { index: to, control: to < from ? 'up' : 'down' });
  };
  return (
    <div ref={rootRef} className="flex max-w-form flex-col items-start gap-2">
      {items.map((item, index) => (
        <div key={index} className="flex w-full min-w-0 items-center gap-0.5">
          <Input
            id={index === 0 ? id : undefined}
            data-list-control="field"
            data-field-path={index === 0 ? path : undefined}
            aria-label={`${label}, item ${index + 1}`}
            aria-invalid={invalid || undefined}
            aria-describedby={describedBy}
            className={cx(INPUT_CLASS, 'mr-1 min-w-0 flex-1')}
            value={item}
            onChange={(event) => {
              const next = [...items];
              next[index] = event.currentTarget.value;
              write(next);
            }}
          />
          <IconButton
            data-list-control="up"
            label={`Move ${label}, item ${index + 1} up`}
            disabled={index === 0}
            onClick={() => swap(index, index - 1)}
          >
            <ChevronUp aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
          <IconButton
            data-list-control="down"
            label={`Move ${label}, item ${index + 1} down`}
            disabled={index === items.length - 1}
            onClick={() => swap(index, index + 1)}
          >
            <ChevronDown aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
          <IconButton
            label={`Remove ${label}, item ${index + 1}`}
            onClick={() =>
              write(
                items.filter((_, position) => position !== index),
                // The next item, or "Add item" after the last one.
                { index, control: 'field' },
              )
            }
          >
            <Trash2 aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
        </div>
      ))}
      <Button
        id={items.length === 0 ? id : undefined}
        data-field-path={items.length === 0 ? path : undefined}
        aria-label={`Add item to ${label}`}
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        onClick={() =>
          write([...items, ''], { index: items.length, control: 'field' })
        }
      >
        Add item
      </Button>
    </div>
  );
}

/** Free text. Spaces around it, often pasted along, never reach the draft. */
function TextEditor({
  label,
  id,
  path,
  value,
  fallback,
  invalid,
  describedBy,
  emptyIsDefault = false,
  onChange,
  placeholder,
  className,
}: EditorProps & { placeholder: string; className: string }) {
  const { presentation } = classifyConfigLeaf(path, 'string');
  const [typed, setTyped] = useState<string | null>(null);
  const read = (text: string) => {
    const trimmed = text.trim();
    // Emptied, a setting without a default is simply left out.
    return trimmed === '' && (emptyIsDefault || fallback === undefined)
      ? undefined
      : trimmed;
  };
  const shown = value ?? fallback;
  const stored = typeof shown === 'string' ? shown : '';
  return (
    <Input
      type="text"
      autoComplete="off"
      spellCheck={false}
      inputMode={presentation === 'url' ? 'url' : undefined}
      id={id}
      data-field-path={path}
      aria-label={label}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      className={cx(INPUT_CLASS, className)}
      placeholder={
        emptyIsDefault && typeof fallback === 'string' ? fallback : placeholder
      }
      value={
        typed !== null && read(typed) === (value ?? undefined) ? typed : stored
      }
      onChange={(event) => {
        setTyped(event.currentTarget.value);
        onChange(read(event.currentTarget.value));
      }}
      onBlur={() => setTyped((text) => (text === '' ? text : null))}
    />
  );
}

const OTHER_CHOICE = 'other';

/** A list of the usual values, with a text field for anything else. */
function ChoiceOrTextEditor({
  choices,
  ...props
}: EditorProps & { choices: NonNullable<ConfigSettingText['choices']> }) {
  const { label, id, path, value, fallback, invalid, describedBy, onChange } =
    props;
  const shown = value ?? fallback;
  const text = typeof shown === 'string' ? shown : '';
  const [typing, setTyping] = useState(false);
  const other = typing || !Object.hasOwn(choices.options, text);
  return (
    <div className="flex max-w-form flex-col gap-2">
      <Select
        className="w-full"
        id={id}
        data-field-path={path}
        aria-label={label}
        aria-describedby={describedBy}
        aria-invalid={(invalid && !other) || undefined}
        value={other ? OTHER_CHOICE : text}
        options={[
          ...Object.entries(choices.options).map(([option, name]) => ({
            value: option,
            label: name,
          })),
          { value: OTHER_CHOICE, label: choices.other },
        ]}
        onChange={(next) => {
          setTyping(next === OTHER_CHOICE);
          if (next !== OTHER_CHOICE) onChange(next);
        }}
      />
      {other ? (
        <TextEditor
          {...props}
          id={undefined}
          label={`${label}, ${choices.other.toLowerCase()}`}
          className="w-full"
          placeholder={choices.placeholder}
          onChange={(next) => {
            setTyping(true);
            onChange(next);
          }}
        />
      ) : null}
    </div>
  );
}

/** The control for one value: switch, choice, number with unit, list or text. */
export function ScalarEditor(props: EditorProps) {
  const { label, id, path, info, value, fallback, invalid, describedBy } =
    props;
  const { onChange } = props;
  const { text } = configSettingText(path);
  const shown = value ?? fallback;
  if (info.type === 'boolean') {
    const inverted = text?.inverted === true;
    return (
      <ToggleSwitch
        variant="compact"
        className="w-fit"
        id={id}
        data-field-path={path}
        aria-label={label}
        aria-describedby={describedBy}
        checked={(shown === true) !== inverted}
        onChange={(event) => onChange(event.target.checked !== inverted)}
      />
    );
  }
  // A text with fixed values is a choice like any other.
  const options =
    info.type === 'enum'
      ? info.options
      : info.type === 'text' && text?.options
        ? Object.keys(text.options)
        : null;
  if (options)
    return (
      <Select
        className="w-full max-w-form"
        id={id}
        data-field-path={path}
        aria-label={label}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        placeholder="Not set"
        value={shown === undefined ? '' : String(shown)}
        options={options.map((option) => ({
          value: String(option),
          label:
            text?.options?.[String(option)] ?? configKeyLabel(String(option)),
        }))}
        onChange={(next) =>
          onChange(options.find((option) => String(option) === next) ?? next)
        }
      />
    );
  if (info.type === 'number') return <NumberEditor {...props} />;
  if (info.type === 'strings') return <ListEditor {...props} />;
  if (text?.choices)
    return <ChoiceOrTextEditor {...props} choices={text.choices} />;
  return <TextEditor {...props} className="max-w-form" placeholder="Not set" />;
}
