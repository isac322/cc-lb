import { Check, ChevronLeft, ChevronRight, Search, X } from 'lucide-react';
import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { useMediaQuery } from '../layout/useMediaQuery';
import { Button, cx, IconButton, Modal, Spinner } from '../ui/primitives';
import { PHONE_QUERY } from './useElementWidth';
import { useSheetHistory } from './useSheetHistory';

export interface FilterOption {
  value: string;
  label: string;
  hint?: string;
  icon?: ReactNode;
}

export interface FilterField {
  /** Stable id, usually the URL search param. */
  id: string;
  label: string;
  /** What the field covers, shown beside it in the list. */
  description?: string;
  /** What to type, shown in the empty input; `description` by default. */
  placeholder?: string;
  options?: readonly FilterOption[];
  /** Loads options for the typed text. Reject to show the error with Retry. */
  loadOptions?: (
    query: string,
    signal: AbortSignal,
  ) => Promise<readonly FilterOption[]>;
  /** Accept any typed text as the value. */
  free?: boolean;
  /**
   * Recognises pasted text (a request ID, a session ID) without choosing the
   * field first. With `free`, it also validates typed text.
   */
  parse?: (text: string) => FilterOption | null;
  /** A value opens something instead of filtering, so the sheet closes first. */
  opens?: boolean;
  /** What applies without a value, when that is not "Any": a default. */
  anyLabel?: string;
  /** Keep several values of this field; one value replaces the last by default. */
  multiple?: boolean;
}

export interface FilterValue {
  field: string;
  value: string;
  label: string;
}

export interface FilterBarProps {
  fields: readonly FilterField[];
  value: readonly FilterValue[];
  onChange: (value: FilterValue[]) => void;
  placeholder: string;
  /** Range control, Live and overflow menu. */
  trailing?: ReactNode;
  /** Names the search field, e.g. "Filter requests". */
  ariaLabel?: string;
  className?: string;
}

const MAX_VALUES = 50;
const MAX_VALUES_PER_FIELD = 4;

/** A shorter piece of an ID would match people and upstreams by accident. */
const MIN_ID_PREFIX = 6;

function matches(option: FilterOption, query: string): boolean {
  const needle = query.toLowerCase();
  const value = option.value.toLowerCase();
  return (
    option.label.toLowerCase().includes(needle) ||
    value === needle ||
    (needle.length >= MIN_ID_PREFIX && value.startsWith(needle))
  );
}

const hintOf = (field: FilterField) => field.placeholder ?? field.description;

type AsyncOptions = {
  options: readonly FilterOption[];
  loading: boolean;
  failed: boolean;
  retry: () => void;
};

/** Options of `field` for `query`; an async field loads 200 ms after typing. */
function useFieldOptions(
  field: FilterField | undefined,
  query: string,
): AsyncOptions {
  const load = field?.loadOptions;
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{
    load: FilterField['loadOptions'];
    query: string;
    attempt: number;
    options: readonly FilterOption[];
    failed: boolean;
  } | null>(null);

  useEffect(() => {
    if (!load) return;
    const controller = new AbortController();
    const settle = (options: readonly FilterOption[], failed: boolean) => {
      if (controller.signal.aborted) return;
      setResult({ load, query, attempt, options, failed });
    };
    const timer = setTimeout(
      () => {
        load(query, controller.signal).then(
          (options) => settle(options, false),
          () => settle([], true),
        );
      },
      query === '' ? 0 : 200,
    );
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [load, query, attempt]);

  const retry = () => setAttempt((count) => count + 1);
  if (!load) {
    const all = field?.options ?? [];
    return {
      options: (query === ''
        ? all
        : all.filter((option) => matches(option, query))
      ).slice(0, MAX_VALUES),
      loading: false,
      failed: false,
      retry,
    };
  }
  const current =
    result?.load === load &&
    result.query === query &&
    result.attempt === attempt;
  return {
    options:
      result?.load === load && !result.failed
        ? result.options.slice(0, MAX_VALUES)
        : [],
    loading: !current,
    failed: current && result.failed,
    retry,
  };
}

/** Typed text as a value of `field`, or null when the field refuses it. */
function typedOption(field: FilterField, text: string): FilterOption | null {
  if (text === '') return null;
  if (field.parse) return field.parse(text);
  return field.free ? { value: text, label: text } : null;
}

function withValue(
  fields: readonly FilterField[],
  value: readonly FilterValue[],
  field: FilterField,
  option: FilterOption,
): FilterValue[] {
  const kept = value.filter((entry) =>
    entry.field !== field.id
      ? true
      : field.multiple && entry.value !== option.value,
  );
  const order = new Map(fields.map((entry, index) => [entry.id, index]));
  return [
    ...kept,
    { field: field.id, value: option.value, label: option.label },
  ].sort((a, b) => (order.get(a.field) ?? 0) - (order.get(b.field) ?? 0));
}

/** Room for the search icon, the input and `Clear all` beside the chips. */
const INPUT_ROOM_PX = 280;

/**
 * Whether the chips need the whole row: they do not fit on one line beside the
 * controls. Measured on widths that do not depend on the answer.
 */
function useOwnRow(
  rootRef: RefObject<HTMLElement | null>,
  value: readonly FilterValue[],
): boolean {
  const [ownRow, setOwnRow] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: other chips have other widths.
  useLayoutEffect(() => {
    const root = rootRef.current;
    const bar = root?.parentElement;
    if (!root || !bar || typeof ResizeObserver === 'undefined') return;
    const measure = () => {
      const chips = [...root.querySelectorAll<HTMLElement>('[data-chip]')];
      const trailing = [...bar.children].filter((child) => child !== root);
      const width = (elements: Element[]) =>
        elements.reduce(
          (sum, element) => sum + element.getBoundingClientRect().width + 12,
          0,
        );
      setOwnRow(
        chips.length > 0 &&
          width(chips) + INPUT_ROOM_PX > bar.clientWidth - width(trailing),
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(bar);
    return () => observer.disconnect();
  }, [rootRef, value.map((entry) => entry.label).join('\n')]);
  return ownRow;
}

type Suggestion =
  | { kind: 'field'; key: string; field: FilterField }
  | {
      kind: 'value';
      key: string;
      field: FilterField;
      option: FilterOption;
      typed: boolean;
    };

const LIST_ITEM_CLASS =
  'flex min-h-11 cursor-pointer items-center gap-2.5 rounded-sm px-2.5 py-1.5 text-body text-text lg:min-h-8';

function InlineFilterBar({
  fields,
  value,
  onChange,
  placeholder,
  ariaLabel,
}: Omit<FilterBarProps, 'trailing' | 'className'>) {
  const [text, setText] = useState('');
  const [fieldId, setFieldId] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  /** Null until someone moves through the list. */
  const [active, setActive] = useState<number | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const ownRow = useOwnRow(rootRef, value);
  const field = fields.find((entry) => entry.id === fieldId);
  const query = text.trim();
  const loaded = useFieldOptions(field, query);

  const suggestions = useMemo<Suggestion[]>(() => {
    const readValue = (
      owner: FilterField,
      option: FilterOption,
      typed = false,
    ): Suggestion => ({
      kind: 'value',
      key: `${owner.id}:${typed ? 'typed:' : ''}${option.value}`,
      field: owner,
      option,
      typed,
    });
    if (field) {
      const typed = typedOption(field, query);
      const exact = loaded.options.some(
        (option) => option.value === typed?.value,
      );
      return [
        ...(typed && !exact ? [readValue(field, typed, true)] : []),
        ...loaded.options.map((option) => readValue(field, option)),
      ];
    }
    if (query === '') {
      return fields.map((entry) => ({
        kind: 'field',
        key: entry.id,
        field: entry,
      }));
    }
    const lower = query.toLowerCase();
    const parsed = fields.flatMap((entry) => {
      const option = entry.parse?.(query);
      if (!option) return [];
      const known = entry.options?.some(({ value }) => value === option.value);
      return [{ known, suggestion: readValue(entry, option, true) }];
    });
    return [
      // Pasted IDs first, those seen on the page before the others, then named
      // values, then fields, then free text.
      ...parsed.filter(({ known }) => known).map((item) => item.suggestion),
      ...parsed.filter(({ known }) => !known).map((item) => item.suggestion),
      ...fields.flatMap((entry) =>
        (entry.options ?? [])
          .filter(
            (option) =>
              matches(option, query) &&
              // Already offered above as the pasted value.
              entry.parse?.(query)?.value !== option.value,
          )
          .slice(0, MAX_VALUES_PER_FIELD)
          .map((option) => readValue(entry, option)),
      ),
      ...fields
        .filter((entry) => entry.label.toLowerCase().includes(lower))
        .map<Suggestion>((entry) => ({
          kind: 'field',
          key: entry.id,
          field: entry,
        })),
      ...fields
        .filter((entry) => entry.free && !entry.parse)
        .map((entry) => readValue(entry, { value: query, label: query }, true)),
    ];
  }, [field, fields, loaded.options, query]);

  // Opened on a chip, the list starts at the value that applies.
  const applied = suggestions.findIndex(
    (entry) =>
      field &&
      query === '' &&
      entry.kind === 'value' &&
      value.some(
        (chip) =>
          chip.field === entry.field.id && chip.value === entry.option.value,
      ),
  );
  const activeIndex = Math.min(
    active ?? Math.max(0, applied),
    suggestions.length - 1,
  );
  const optionId = (index: number) => `${listId}-${index}`;

  useEffect(() => {
    if (!open) return;
    listRef.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView({ block: 'nearest' });
  });

  const edit = (next: string | null) => {
    setFieldId(next);
    setText('');
    setActive(null);
    setOpen(true);
    inputRef.current?.focus();
  };
  const choose = (suggestion: Suggestion) => {
    if (suggestion.kind === 'field') {
      edit(suggestion.field.id);
      return;
    }
    onChange(withValue(fields, value, suggestion.field, suggestion.option));
    setFieldId(null);
    setText('');
    setActive(null);
    setOpen(false);
    inputRef.current?.focus();
  };
  const remove = (entry: FilterValue) => {
    onChange(value.filter((other) => other !== entry));
    inputRef.current?.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    switch (event.key) {
      case 'ArrowDown':
      case 'ArrowUp': {
        event.preventDefault();
        if (!open) {
          setOpen(true);
          return;
        }
        if (suggestions.length === 0) return;
        const step = event.key === 'ArrowDown' ? 1 : -1;
        setActive(
          (activeIndex + step + suggestions.length) % suggestions.length,
        );
        return;
      }
      case 'Enter': {
        const suggestion = suggestions[activeIndex];
        if (!open || !suggestion) return;
        event.preventDefault();
        choose(suggestion);
        return;
      }
      case 'Escape':
        if (!open && fieldId === null && text === '') return;
        event.preventDefault();
        event.stopPropagation();
        if (fieldId !== null || text !== '') {
          setFieldId(null);
          setText('');
          setActive(null);
        } else {
          setOpen(false);
        }
        return;
      case 'Backspace': {
        if (text !== '') return;
        if (fieldId !== null) {
          setFieldId(null);
          setActive(null);
          return;
        }
        const last = value.at(-1);
        if (last && !event.repeat) remove(last);
        return;
      }
    }
  };

  const status = !open
    ? ''
    : loaded.loading && field
      ? 'Loading'
      : suggestions.length === 0
        ? 'No matches'
        : `${suggestions.length} suggestions`;

  return (
    <div
      ref={rootRef}
      className={cx(
        'relative min-w-0 flex-1',
        ownRow ? 'basis-full' : 'basis-80',
      )}
      onBlur={(event) => {
        if (event.currentTarget.contains(event.relatedTarget)) return;
        // What was typed stays, to go on with it.
        setOpen(false);
        if (text === '') setFieldId(null);
        setActive(null);
      }}
    >
      <div
        className="flex min-h-11 flex-wrap items-center gap-1.5 rounded-md border border-subtle-strong px-2 py-1 focus-within:border-accent focus-within:outline-2 focus-within:outline-accent focus-within:outline-offset-1 lg:min-h-9"
        onMouseDown={(event) => {
          if (event.target !== event.currentTarget) return;
          event.preventDefault();
          inputRef.current?.focus();
        }}
      >
        <Search
          aria-hidden="true"
          strokeWidth={1.75}
          className="ml-0.5 size-4 shrink-0 text-text-faint"
        />
        {value.map((entry) => {
          const owner = fields.find((other) => other.id === entry.field);
          const name = owner ? `${owner.label}: ${entry.label}` : entry.label;
          return (
            <span
              key={`${entry.field}:${entry.value}`}
              data-chip=""
              className="inline-flex max-w-full items-stretch rounded-sm bg-raise-2 text-body-sm text-text"
            >
              <button
                type="button"
                aria-label={`Change filter ${name}`}
                className="min-h-9 min-w-0 truncate rounded-l-sm pl-2 text-left focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1 lg:min-h-6"
                onClick={() => edit(entry.field)}
              >
                {owner ? (
                  <span className="text-text-faint">{`${owner.label} `}</span>
                ) : null}
                {entry.label}
              </button>
              <button
                type="button"
                aria-label={`Remove filter ${name}`}
                className="inline-flex min-w-9 items-center justify-center rounded-r-sm text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1 lg:min-w-6"
                onClick={() => remove(entry)}
              >
                <X aria-hidden="true" className="size-3.5" strokeWidth={1.75} />
              </button>
            </span>
          );
        })}
        {field ? (
          <span className="text-body-sm text-text-muted">{field.label}</span>
        ) : null}
        <input
          ref={inputRef}
          type="text"
          role="combobox"
          aria-label={
            field
              ? `${field.label} value`
              : (ariaLabel ?? placeholder.replace(/[.…]+$/, ''))
          }
          aria-expanded={open}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={
            open && suggestions.length > 0 ? optionId(activeIndex) : undefined
          }
          autoComplete="off"
          autoCapitalize="none"
          spellCheck={false}
          className="h-7 min-w-32 flex-1 bg-transparent px-1 text-body text-text outline-none placeholder:text-text-faint"
          placeholder={
            field
              ? hintOf(field)
              : value.length > 0
                ? 'Add a filter'
                : placeholder
          }
          value={text}
          onFocus={() => setOpen(true)}
          onClick={() => setOpen(true)}
          onChange={(event) => {
            setText(event.currentTarget.value);
            setActive(null);
            setOpen(true);
          }}
          onKeyDown={onKeyDown}
        />
        {value.length > 1 ? (
          <Button
            variant="ghost"
            className="h-7 min-h-9 lg:min-h-7"
            onClick={() => {
              onChange([]);
              inputRef.current?.focus();
            }}
          >
            Clear all
          </Button>
        ) : null}
      </div>
      <span role="status" className="sr-only">
        {status}
      </span>
      <div
        hidden={!open}
        className="glass-strong absolute inset-x-0 top-full z-40 mt-1.5 max-w-[34rem] rounded-md p-1"
        // Keep focus in the input: the list is driven by aria-activedescendant.
        onMouseDown={(event) => event.preventDefault()}
      >
        <div
          ref={listRef}
          id={listId}
          role="listbox"
          aria-label={field ? `${field.label} values` : 'Filter'}
          // The list itself scrolls: arrow keys in the input bring each option
          // into view, so it needs no Tab stop of its own.
          className="max-h-[min(19rem,45dvh)] overflow-y-auto"
        >
          {open
            ? suggestions.map((suggestion, index) => {
                const selected = index === activeIndex;
                const chosen =
                  suggestion.kind === 'value' &&
                  value.some(
                    (entry) =>
                      entry.field === suggestion.field.id &&
                      entry.value === suggestion.option.value,
                  );
                return (
                  <div
                    key={suggestion.key}
                    id={optionId(index)}
                    role="option"
                    aria-selected={selected}
                    className={cx(LIST_ITEM_CLASS, selected && 'bg-raise-2')}
                    onPointerMove={() => {
                      if (index !== activeIndex) setActive(index);
                    }}
                    onClick={() => choose(suggestion)}
                  >
                    {suggestion.kind === 'field' ? (
                      <>
                        <span className="font-medium">
                          {suggestion.field.label}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-text-faint">
                          {suggestion.field.description}
                        </span>
                        <ChevronRight
                          aria-hidden="true"
                          className="size-4 shrink-0 text-text-faint"
                          strokeWidth={1.75}
                        />
                      </>
                    ) : (
                      <>
                        {field ? null : (
                          <span className="shrink-0 text-text-faint">
                            {suggestion.field.label}
                          </span>
                        )}
                        {suggestion.option.icon ? (
                          <span
                            aria-hidden="true"
                            className="inline-flex shrink-0 text-text-muted"
                          >
                            {suggestion.option.icon}
                          </span>
                        ) : null}
                        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                          {suggestion.typed && suggestion.field.free
                            ? `“${suggestion.option.label}”`
                            : suggestion.option.label}
                        </span>
                        {suggestion.option.hint ? (
                          <span className="shrink-0 text-caption text-text-faint">
                            {suggestion.option.hint}
                          </span>
                        ) : null}
                        {chosen ? (
                          <Check
                            aria-label="Applied"
                            className="size-4 shrink-0"
                            strokeWidth={1.75}
                          />
                        ) : null}
                      </>
                    )}
                  </div>
                );
              })
            : null}
        </div>
        {field && loaded.loading ? (
          <div className="flex items-center gap-2 px-2.5 py-2 text-body-sm text-text-muted">
            <Spinner className="size-3.5" />
            Loading
          </div>
        ) : null}
        {field && loaded.failed ? (
          <div className="flex items-center justify-between gap-3 px-2.5 py-1 text-body-sm text-danger-text">
            {`Could not load ${field.label.toLowerCase()} values.`}
            <Button variant="ghost" onClick={loaded.retry}>
              Retry
            </Button>
          </div>
        ) : null}
        {suggestions.length === 0 && !loaded.loading && !loaded.failed ? (
          <p className="px-2.5 py-2 text-body-sm text-text-muted">
            {field && query === '' && (field.free || field.parse)
              ? (hintOf(field) ?? `Type a ${field.label.toLowerCase()}`)
              : `Nothing matches “${query}”.`}
          </p>
        ) : null}
      </div>
    </div>
  );
}

function SheetFieldValues({
  field,
  value,
  onPick,
  onClear,
}: {
  field: FilterField;
  value: readonly FilterValue[];
  onPick: (option: FilterOption) => void;
  onClear: () => void;
}) {
  const [text, setText] = useState('');
  const query = text.trim();
  const loaded = useFieldOptions(field, query);
  const typed = typedOption(field, query);
  const applied = value.filter((entry) => entry.field === field.id);
  const isApplied = (option: FilterOption) =>
    applied.some((entry) => entry.value === option.value);
  const searchable =
    field.free ||
    field.parse != null ||
    field.loadOptions != null ||
    (field.options?.length ?? 0) > 8;
  const row = (option: FilterOption, label: string, key: string) => (
    <li key={key}>
      <button
        type="button"
        aria-pressed={isApplied(option)}
        className="flex min-h-12 w-full items-center gap-3 border-b border-subtle py-2 text-left text-body text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
        onClick={() => onPick(option)}
      >
        {option.icon ? (
          <span aria-hidden="true" className="inline-flex text-text-muted">
            {option.icon}
          </span>
        ) : null}
        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{label}</span>
        {option.hint ? (
          <span className="text-caption text-text-faint">{option.hint}</span>
        ) : null}
        {isApplied(option) ? (
          <Check
            aria-hidden="true"
            className="size-4 shrink-0"
            strokeWidth={1.75}
          />
        ) : null}
      </button>
    </li>
  );
  return (
    <div>
      {searchable ? (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            const option = typed ?? loaded.options[0];
            if (option) onPick(option);
          }}
        >
          <input
            type="text"
            aria-label={`${field.label} value`}
            placeholder={hintOf(field) ?? 'Search'}
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            className="h-11 w-full rounded-md border border-subtle-strong bg-transparent px-3 text-base text-text placeholder:text-text-faint focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
            value={text}
            onChange={(event) => setText(event.currentTarget.value)}
          />
        </form>
      ) : null}
      <ul className="mt-1">
        {applied.length > 0 ? (
          <li>
            <button
              type="button"
              className="flex min-h-12 w-full items-center border-b border-subtle text-left text-body text-accent-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
              onClick={onClear}
            >
              {field.anyLabel ?? `Any ${field.label.toLowerCase()}`}
            </button>
          </li>
        ) : null}
        {typed && !loaded.options.some((option) => option.value === typed.value)
          ? row(typed, `Use “${typed.label}”`, 'typed')
          : null}
        {loaded.options.map((option) =>
          row(option, option.label, option.value),
        )}
      </ul>
      {loaded.loading ? (
        <p role="status" className="py-3 text-body-sm text-text-muted">
          Loading
        </p>
      ) : null}
      {loaded.failed ? (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 py-2 text-body-sm text-danger-text"
        >
          {`Could not load ${field.label.toLowerCase()} values.`}
          <Button onClick={loaded.retry}>Retry</Button>
        </div>
      ) : null}
      {!loaded.loading &&
      !loaded.failed &&
      loaded.options.length === 0 &&
      !typed &&
      query !== '' ? (
        <p role="status" className="py-3 text-body-sm text-text-muted">
          {`Nothing matches “${query}”.`}
        </p>
      ) : null}
    </div>
  );
}

function FilterSheet({
  fields,
  value,
  onChange,
}: Pick<FilterBarProps, 'fields' | 'value' | 'onChange'>) {
  const [open, setOpen] = useState(false);
  const [fieldId, setFieldId] = useState<string | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const lastField = useRef<string | null>(null);
  const field = fields.find((entry) => entry.id === fieldId);
  useSheetHistory(open, () => setOpen(false));

  // Moving between the field list and one field keeps focus in the sheet.
  useEffect(() => {
    if (!open) return;
    const body = bodyRef.current;
    if (fieldId !== null) {
      lastField.current = fieldId;
      body
        ?.querySelector<HTMLElement>('[data-sheet-back]')
        ?.focus({ preventScroll: true });
    } else if (lastField.current !== null) {
      body
        ?.querySelector<HTMLElement>(
          `[data-field="${CSS.escape(lastField.current)}"]`,
        )
        ?.focus();
      lastField.current = null;
    }
  }, [open, fieldId]);

  // One filter is named; a count alone would not say what is left out.
  const only = value.length === 1 ? value[0] : undefined;
  const onlyLabel =
    only &&
    `${fields.find((entry) => entry.id === only.field)?.label}: ${only.label}`;
  return (
    <>
      <Button
        className="min-h-11"
        aria-haspopup="dialog"
        aria-label={only ? `Filter, ${onlyLabel}` : undefined}
        onClick={() => {
          setFieldId(null);
          setOpen(true);
        }}
      >
        <span className="block max-w-40 truncate">
          {onlyLabel ??
            (value.length > 0 ? `Filter (${value.length})` : 'Filter')}
        </span>
      </Button>
      <Modal
        open={open}
        onOpenChange={(next) => setOpen(next)}
        title="Filter"
        layout="wizard"
        scrollResetKey={fieldId ?? ''}
        footer={
          <>
            {value.length > 0 ? (
              <Button variant="ghost" onClick={() => onChange([])}>
                Clear all
              </Button>
            ) : null}
            <Button
              variant="primary"
              className="flex-1"
              onClick={() => setOpen(false)}
            >
              Show results
            </Button>
          </>
        }
      >
        <div ref={bodyRef} className="min-h-0 flex-1 overflow-y-auto p-4">
          {field ? (
            <>
              <div className="mb-3 flex items-center gap-1">
                <IconButton
                  label="Back to all filters"
                  data-sheet-back=""
                  className="-ml-3"
                  onClick={() => setFieldId(null)}
                >
                  <ChevronLeft aria-hidden="true" strokeWidth={1.75} />
                </IconButton>
                <h3 className="text-title-section text-text">{field.label}</h3>
              </div>
              <SheetFieldValues
                key={field.id}
                field={field}
                value={value}
                onPick={(option) => {
                  if (field.opens) setOpen(false);
                  onChange(withValue(fields, value, field, option));
                  if (!field.multiple) setFieldId(null);
                }}
                onClear={() => {
                  onChange(value.filter((entry) => entry.field !== field.id));
                  setFieldId(null);
                }}
              />
            </>
          ) : (
            <ul>
              {fields.map((entry) => {
                const applied = value.filter(
                  (other) => other.field === entry.id,
                );
                return (
                  <li key={entry.id}>
                    <button
                      type="button"
                      data-field={entry.id}
                      className="flex min-h-13 w-full items-center gap-3 border-b border-subtle py-2 text-left text-body focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
                      onClick={() => setFieldId(entry.id)}
                    >
                      <span className="shrink-0 text-text">{entry.label}</span>
                      <span
                        className={cx(
                          'min-w-0 flex-1 text-right [overflow-wrap:anywhere]',
                          applied.length > 0
                            ? 'font-medium text-text'
                            : 'text-text-faint',
                        )}
                      >
                        {applied.length > 0
                          ? applied.map((other) => other.label).join(', ')
                          : (entry.anyLabel ?? 'Any')}
                      </span>
                      <ChevronRight
                        aria-hidden="true"
                        className="size-4 shrink-0 text-text-faint"
                        strokeWidth={1.75}
                      />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </Modal>
    </>
  );
}

/**
 * One filter input for every field: focus lists the fields, choosing one
 * lists its values, typing searches both. Applied filters are chips that
 * reopen their field. On phones the same fields open as a full-height sheet.
 */
export function FilterBar({ trailing, className, ...bar }: FilterBarProps) {
  const phone = useMediaQuery(PHONE_QUERY);
  return (
    <div
      className={cx(
        'flex flex-wrap items-center gap-3 max-sm:gap-1.5',
        className,
      )}
    >
      {phone ? (
        <FilterSheet
          fields={bar.fields}
          value={bar.value}
          onChange={bar.onChange}
        />
      ) : (
        <InlineFilterBar {...bar} />
      )}
      {trailing}
    </div>
  );
}
