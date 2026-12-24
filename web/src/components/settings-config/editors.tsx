import { Input } from '@ui-sdk/react/input';
import { ChevronDown, ChevronUp, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import {
  type ConfigSettingText,
  classifyConfigLeaf,
  configKeyLabel,
  configSettingText,
} from '../../lib/configEditorModel';
import {
  Button,
  cx,
  IconButton,
  INPUT_CLASS,
  ToggleSwitch,
} from '../ui/primitives';
import { Select } from '../ui/Select';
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
  path: string;
  info: ScalarInfo;
  /** The draft's value; undefined when the setting is left out. */
  value: unknown;
  /** Used, and shown, while the setting is left out. */
  fallback: unknown;
  invalid: boolean;
  describedBy?: string;
  /** Undefined leaves the setting out of the file. */
  onChange: (next: unknown) => void;
}

function NumberEditor({
  label,
  path,
  value,
  fallback,
  invalid,
  describedBy,
  onChange,
}: EditorProps) {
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
    const amount = Number(trimmed);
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
              ? String(shown / natural.factor)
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

function ListEditor({
  label,
  path,
  value,
  fallback,
  invalid,
  describedBy,
  onChange,
}: EditorProps) {
  const shown = value ?? fallback;
  const items = Array.isArray(shown)
    ? shown.filter((item): item is string => typeof item === 'string')
    : [];
  const swap = (from: number, to: number) => {
    const next = [...items];
    [next[from], next[to]] = [items[to] as string, items[from] as string];
    onChange(next);
  };
  return (
    <div className="flex max-w-form flex-col items-start gap-2">
      {items.map((item, index) => (
        <div key={index} className="flex w-full min-w-0 items-center gap-0.5">
          <Input
            data-field-path={index === 0 ? path : undefined}
            aria-label={`${label}, item ${index + 1}`}
            aria-invalid={invalid || undefined}
            aria-describedby={describedBy}
            className={cx(INPUT_CLASS, 'mr-1 min-w-0 flex-1')}
            value={item}
            onChange={(event) => {
              const next = [...items];
              next[index] = event.currentTarget.value;
              onChange(next);
            }}
          />
          <IconButton
            label={`Move ${label}, item ${index + 1} up`}
            disabled={index === 0}
            onClick={() => swap(index, index - 1)}
          >
            <ChevronUp aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
          <IconButton
            label={`Move ${label}, item ${index + 1} down`}
            disabled={index === items.length - 1}
            onClick={() => swap(index, index + 1)}
          >
            <ChevronDown aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
          <IconButton
            label={`Remove ${label}, item ${index + 1}`}
            onClick={() =>
              onChange(items.filter((_, position) => position !== index))
            }
          >
            <Trash2 aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
        </div>
      ))}
      <Button
        data-field-path={items.length === 0 ? path : undefined}
        aria-label={`Add item to ${label}`}
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        onClick={() => onChange([...items, ''])}
      >
        Add item
      </Button>
    </div>
  );
}

const OTHER_CHOICE = 'other';

/** A list of the usual values, with a text field for anything else. */
function ChoiceOrTextEditor({
  choices,
  ...props
}: EditorProps & { choices: NonNullable<ConfigSettingText['choices']> }) {
  const { label, path, value, fallback, invalid, describedBy, onChange } =
    props;
  const shown = value ?? fallback;
  const text = typeof shown === 'string' ? shown : '';
  const [typing, setTyping] = useState(false);
  const other = typing || !Object.hasOwn(choices.options, text);
  return (
    <div className="flex max-w-form flex-col gap-2">
      <Select
        className="w-full"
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
        <Input
          type="text"
          autoComplete="off"
          spellCheck={false}
          aria-label={`${label}, ${choices.other.toLowerCase()}`}
          aria-describedby={describedBy}
          aria-invalid={invalid || undefined}
          className={INPUT_CLASS}
          placeholder={choices.placeholder}
          value={text}
          onChange={(event) => {
            setTyping(true);
            onChange(event.currentTarget.value);
          }}
        />
      ) : null}
    </div>
  );
}

/** The control for one value: switch, choice, number with unit, list or text. */
export function ScalarEditor(props: EditorProps) {
  const { label, path, info, value, fallback, invalid, describedBy, onChange } =
    props;
  const { text } = configSettingText(path);
  const shown = value ?? fallback;
  if (info.type === 'boolean') {
    const inverted = text?.inverted === true;
    return (
      <ToggleSwitch
        variant="compact"
        className="w-fit"
        data-field-path={path}
        aria-label={label}
        aria-describedby={describedBy}
        checked={(shown === true) !== inverted}
        onChange={(event) => onChange(event.target.checked !== inverted)}
      />
    );
  }
  if (info.type === 'enum')
    return (
      <Select
        className="w-full max-w-form"
        data-field-path={path}
        aria-label={label}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        placeholder="Not set"
        value={shown === undefined ? '' : String(shown)}
        options={info.options.map((option) => ({
          value: String(option),
          label:
            text?.options?.[String(option)] ?? configKeyLabel(String(option)),
        }))}
        onChange={(next) =>
          onChange(
            info.options.find((option) => String(option) === next) ?? next,
          )
        }
      />
    );
  if (info.type === 'number') return <NumberEditor {...props} />;
  if (info.type === 'strings') return <ListEditor {...props} />;
  if (text?.choices)
    return <ChoiceOrTextEditor {...props} choices={text.choices} />;
  const { presentation } = classifyConfigLeaf(path, 'string');
  return (
    <Input
      type="text"
      autoComplete="off"
      spellCheck={false}
      inputMode={presentation === 'url' ? 'url' : undefined}
      data-field-path={path}
      aria-label={label}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      className={cx(INPUT_CLASS, 'max-w-form')}
      placeholder="Not set"
      value={typeof shown === 'string' ? shown : ''}
      onChange={(event) =>
        // Emptied, a setting without a default is simply left out.
        onChange(
          event.currentTarget.value === '' && fallback === undefined
            ? undefined
            : event.currentTarget.value,
        )
      }
    />
  );
}
