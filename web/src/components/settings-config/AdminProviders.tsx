import { ChevronDown, ChevronUp, Plus, Trash2 } from 'lucide-react';
import { type ReactNode, useEffect, useId, useRef, useState } from 'react';
import {
  configKeyLabel,
  configSettingText,
  getConfigValue,
  resolveConfigSchema,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import { ValueRow } from '../kit/ValueRow';
import { Button, Notice } from '../ui/primitives';
import { Select } from '../ui/Select';
import { ScalarEditor } from './editors';
import {
  ConfigKey,
  focusField,
  IssueText,
  Risk,
  RowEscape,
  RowValue,
} from './SettingRowView';
import { useSettings } from './SettingsContext';
import {
  cloneJson,
  isJsonObject,
  isSameJson,
  type JsonObject,
  objectProperties,
} from './schema';
import { keepEditedRowInView } from './scrollRoom';
import {
  ADMIN_PROVIDERS_PATH,
  formatSetting,
  overrideForPath,
  overrideSource,
  pathContains,
  providerErrors,
  scalarInfo,
  schemaAtPath,
  taggedVariants,
} from './settingRows';

const KIND_TEXT = configSettingText(`${ADMIN_PROVIDERS_PATH}[0].kind`).text;

function providerSummary(provider: JsonObject): string {
  const kind =
    typeof provider.kind === 'string'
      ? (KIND_TEXT?.options?.[provider.kind] ?? configKeyLabel(provider.kind))
      : 'No type';
  if (typeof provider.token_env === 'string' && provider.token_env)
    return `${kind} from ${provider.token_env}`;
  if (typeof provider.team_domain === 'string' && provider.team_domain)
    return `${kind}, ${provider.team_domain}`;
  return kind;
}

function LabelledField({
  label,
  htmlFor,
  help,
  children,
}: {
  label: string;
  htmlFor: string;
  help?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={htmlFor} className="w-fit text-label text-text-muted">
        {label}
      </label>
      {children}
      {help ? (
        <span className="max-w-[65ch] text-caption text-text-faint">
          {help}
        </span>
      ) : null}
    </div>
  );
}

/** Fields typed for one type of a provider, while another one is chosen. */
type KeptFields = Record<string, JsonObject>;

/** How administrators sign in: an ordered list, each entry one row. */
export function AdminProviders() {
  const { data, value, generation, issues, canEdit } = useSettings();
  const { isOpen, setOpen, onChange } = useSettings();
  const { typing, setTyping, leaveField } = useSettings();
  const errorId = useId();
  const listSchema = schemaAtPath(data.schema, ADMIN_PROVIDERS_PATH);
  const variants =
    listSchema && isJsonObject(listSchema.items)
      ? taggedVariants(
          data.schema,
          resolveConfigSchema(data.schema, listSchema.items),
        )
      : [];
  const read = (source: unknown) => {
    const list = getConfigValue(source, ADMIN_PROVIDERS_PATH);
    return Array.isArray(list) ? list.filter(isJsonObject) : [];
  };
  const providers = read(value);
  const filed = getConfigValue(data.file_config, ADMIN_PROVIDERS_PATH);
  const changed = !isSameJson(
    getConfigValue(value, ADMIN_PROVIDERS_PATH) ?? [],
    filed ?? [],
  );
  const errors = changed ? providerErrors(data.schema, value) : [];
  const rootRef = useRef<HTMLDivElement>(null);
  const kept = useRef<(KeptFields | undefined)[]>([]);
  // What each opened row held when it opened; Escape puts it back, and takes
  // an added one away. The rows are told apart by position only, so this moves
  // with them.
  const [opened, setOpened] = useState<(JsonObject | 'added' | undefined)[]>(
    [],
  );
  const [openedIn, setOpenedIn] = useState(generation);
  /** Finds the control that takes focus once the list has changed. */
  const focusNext = useRef<((root: HTMLElement) => HTMLElement | null) | null>(
    null,
  );
  useEffect(() => {
    const find = focusNext.current;
    focusNext.current = null;
    if (find && rootRef.current) find(rootRef.current)?.focus();
  });
  const override = overrideForPath(data.overrides, ADMIN_PROVIDERS_PATH);
  const write = (next: readonly JsonObject[]) =>
    onChange(setConfigValue(value, ADMIN_PROVIDERS_PATH, next) as JsonObject);
  const rowPath = (index: number) => `${ADMIN_PROVIDERS_PATH}[${index}]`;
  const open = providers.map((_, index) => canEdit && isOpen(rowPath(index)));
  if (openedIn !== generation) {
    setOpenedIn(generation);
    setOpened(
      open.map((isOpened, index) => (isOpened ? providers[index] : undefined)),
    );
  } else if (
    open.length !== opened.length ||
    open.some((isOpened, index) => isOpened !== (opened[index] !== undefined))
  )
    setOpened(
      open.map((isOpened, index) =>
        isOpened ? (opened[index] ?? providers[index]) : undefined,
      ),
    );
  const close = (index: number) => {
    kept.current[index] = undefined;
    setTyping(null);
    setOpen(rowPath(index), false);
  };
  /** Rearranges the rows with everything that belongs to them. */
  const arrange = (order: readonly number[]) => {
    kept.current = order.map((index) => kept.current[index]);
    setOpened(order.map((index) => opened[index]));
    for (let row = 0; row < providers.length; row += 1)
      setOpen(rowPath(row), open[order[row] ?? -1] ?? false);
    write(order.map((index) => providers[index] as JsonObject));
  };
  const move = (from: number, to: number) => {
    const order = [...providers.keys()];
    [order[from], order[to]] = [to, from];
    const direction = to < from ? 'up' : 'down';
    focusNext.current = (root) => {
      const row = root.querySelector(`[data-config-path="${rowPath(to)}"]`);
      return (
        row?.querySelector<HTMLElement>(
          `[data-move="${direction}"]:not(:disabled)`,
        ) ??
        row?.querySelector<HTMLElement>('[data-move]:not(:disabled)') ??
        null
      );
    };
    arrange(order);
  };
  const addButton = (root: HTMLElement) =>
    root.querySelector<HTMLElement>('[data-add-provider]');
  const remove = (index: number) => {
    // The row that takes its place, or "Add" after the last one.
    focusNext.current = (root) =>
      root.querySelector<HTMLElement>(
        `[data-config-path="${rowPath(index)}"] button`,
      ) ?? addButton(root);
    arrange([...providers.keys()].filter((position) => position !== index));
  };
  return (
    <div ref={rootRef} data-config-path={ADMIN_PROVIDERS_PATH} tabIndex={-1}>
      {override ? (
        <p className="max-w-[65ch] pb-3 text-body-sm text-text-muted">
          {`cc-lb runs with ${overrideSource(override)}; the list here applies only after you remove that.`}
        </p>
      ) : null}
      {providers.length === 0 ? (
        <Notice tone="warning" title="No sign-in provider in the file">
          {override
            ? 'Administrators sign in through the override above.'
            : 'Make sure another way to sign in exists before you save and restart.'}
        </Notice>
      ) : (
        <div className="border-t border-subtle">
          {providers.map((provider, index) => {
            const path = rowPath(index);
            const name =
              typeof provider.id === 'string' && provider.id
                ? provider.id
                : `Provider ${index + 1}`;
            const variant =
              variants.find((candidate) => candidate.kind === provider.kind) ??
              variants[0];
            const fields = Object.entries(
              variant ? objectProperties(data.schema, variant.schema) : {},
            )
              .filter(([key]) => key !== variant?.property)
              .map(([key, schema]) => {
                const fieldPath = `${path}.${key}`;
                const { text } = configSettingText(fieldPath);
                const info = scalarInfo(data.schema, schema);
                const required =
                  Array.isArray(variant?.schema.required) &&
                  variant.schema.required.includes(key);
                const current = provider[key] ?? undefined;
                return {
                  key,
                  path: fieldPath,
                  info,
                  required,
                  current,
                  fallback: schema.default ?? undefined,
                  label: text?.name ?? configKeyLabel(key),
                  help: text ? text.help : info.description,
                  error:
                    errors.find((error) => error.path === fieldPath)?.message ??
                    null,
                };
              })
              .sort(
                (left, right) =>
                  configSettingText(left.path).order -
                  configSettingText(right.path).order,
              );
            const messages = [
              ...fields.flatMap((field) =>
                changed && field.error && typing !== path
                  ? [{ text: `${field.label}: ${field.error}`, error: true }]
                  : [],
              ),
              ...issues
                .filter((issue) => pathContains(path, issue.path))
                .map((issue) => ({
                  text: issue.message,
                  error: issue.severity === 'error',
                })),
            ];
            const editing = open[index] === true;
            return (
              <RowEscape
                key={index}
                data-config-path={path}
                open={editing}
                subject={name}
                changed={() =>
                  opened[index] === 'added'
                    ? Object.keys(provider).length > 1
                    : !isSameJson(provider, opened[index])
                }
                onRestore={() => {
                  const before = opened[index];
                  if (!before || before === 'added') return;
                  const next = [...providers];
                  next[index] = before;
                  write(next);
                }}
                onClose={() => {
                  if (opened[index] !== 'added') {
                    close(index);
                    return;
                  }
                  setTyping(null);
                  remove(index);
                }}
                onBlur={(event) => {
                  const next = event.relatedTarget;
                  // The form is left by going elsewhere, not by opening one of
                  // its lists or by switching to another window.
                  const stays =
                    next === null
                      ? !document.hasFocus()
                      : event.currentTarget.contains(next) ||
                        next.closest('[data-testid="select-popup"]') !== null;
                  if (!stays) leaveField();
                }}
              >
                <ValueRow
                  label={name}
                  value={
                    <RowValue
                      messages={messages}
                      note={
                        isSameJson(
                          provider,
                          Array.isArray(filed) ? filed[index] : undefined,
                        )
                          ? null
                          : 'changed'
                      }
                    >
                      {providerSummary(provider)}
                    </RowValue>
                  }
                  editLabel={`Edit sign-in provider ${name}`}
                  onEdit={canEdit ? () => setOpen(path, true) : undefined}
                  editor={
                    editing ? (
                      <div className="flex max-w-form flex-col gap-3">
                        <LabelledField
                          label="Type"
                          htmlFor={`${errorId}-${index}-type`}
                        >
                          <Select
                            className="w-full"
                            id={`${errorId}-${index}-type`}
                            data-field-path={`${path}.${variant?.property ?? 'kind'}`}
                            aria-label={`${name}, type`}
                            value={variant?.kind ?? ''}
                            options={variants.map((candidate) => ({
                              value: candidate.kind,
                              label:
                                KIND_TEXT?.options?.[candidate.kind] ??
                                configKeyLabel(candidate.kind),
                            }))}
                            onChange={(kind) => {
                              if (kind === variant?.kind) return;
                              // Going back brings the first type's fields back.
                              const fieldsOf: KeptFields = {
                                ...kept.current[index],
                                ...(variant
                                  ? { [variant.kind]: provider }
                                  : {}),
                              };
                              kept.current[index] = fieldsOf;
                              const { id: _, ...known } = fieldsOf[kind] ?? {};
                              const next = [...providers];
                              next[index] = {
                                [variant?.property ?? 'kind']: kind,
                                ...(provider.id === undefined
                                  ? {}
                                  : { id: provider.id }),
                                ...known,
                              };
                              write(next);
                            }}
                          />
                        </LabelledField>
                        {fields.map((field) => (
                          <LabelledField
                            key={field.key}
                            htmlFor={`${errorId}-${index}-${field.key}`}
                            label={
                              field.required
                                ? field.label
                                : `${field.label} (optional)`
                            }
                            help={field.help}
                          >
                            <ScalarEditor
                              id={`${errorId}-${index}-${field.key}`}
                              emptyIsDefault={!field.required}
                              label={`${name}, ${field.label.toLowerCase()}`}
                              path={field.path}
                              info={field.info}
                              value={field.current}
                              fallback={field.fallback}
                              invalid={
                                changed &&
                                field.error !== null &&
                                typing !== path
                              }
                              describedBy={
                                messages.length > 0
                                  ? `${errorId}-${index}`
                                  : undefined
                              }
                              onChange={(next) => {
                                setTyping(path);
                                onChange(
                                  (next === undefined
                                    ? unsetConfigValue(value, field.path)
                                    : setConfigValue(
                                        value,
                                        field.path,
                                        next,
                                      )) as JsonObject,
                                );
                              }}
                            />
                          </LabelledField>
                        ))}
                        <div role="status">
                          <IssueText
                            id={`${errorId}-${index}`}
                            messages={messages}
                          />
                        </div>
                      </div>
                    ) : null
                  }
                  details={
                    <>
                      <Risk>
                        A wrong sign-in provider can lock every administrator
                        out of this console after the restart.
                      </Risk>
                      <p className="text-body-sm text-text-faint">
                        Config key <ConfigKey path={path} />
                      </p>
                      {canEdit ? (
                        <div className="-ml-3 flex flex-wrap items-center gap-1">
                          <Button
                            variant="ghost"
                            className="!text-text"
                            aria-label={`Done with ${name}`}
                            onClick={() => {
                              setTyping(null);
                              const broken = changed
                                ? fields.find((field) => field.error)
                                : undefined;
                              if (broken) focusField(broken.path);
                              else close(index);
                            }}
                          >
                            Done
                          </Button>
                          <Button
                            variant="ghost"
                            data-move="up"
                            disabled={index === 0}
                            aria-label={`Move ${name} up`}
                            iconLeft={
                              <ChevronUp
                                aria-hidden="true"
                                strokeWidth={1.75}
                              />
                            }
                            onClick={() => move(index, index - 1)}
                          >
                            Move up
                          </Button>
                          <Button
                            variant="ghost"
                            data-move="down"
                            disabled={index === providers.length - 1}
                            aria-label={`Move ${name} down`}
                            iconLeft={
                              <ChevronDown
                                aria-hidden="true"
                                strokeWidth={1.75}
                              />
                            }
                            onClick={() => move(index, index + 1)}
                          >
                            Move down
                          </Button>
                          <Button
                            variant="ghost"
                            aria-label={`Remove ${name}`}
                            iconLeft={
                              <Trash2 aria-hidden="true" strokeWidth={1.75} />
                            }
                            onClick={() => remove(index)}
                          >
                            Remove
                          </Button>
                        </div>
                      ) : null}
                    </>
                  }
                />
              </RowEscape>
            );
          })}
        </div>
      )}
      {canEdit ? (
        <div className="flex flex-wrap items-center gap-2 pt-3">
          <Button
            data-add-provider=""
            iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
            onClick={() => {
              const first = variants[0];
              const path = rowPath(providers.length);
              setOpened([...opened, 'added']);
              setOpen(path, true);
              setTyping(path);
              requestAnimationFrame(() => {
                focusField(`${path}.id`);
                keepEditedRowInView();
              });
              write([
                ...providers,
                { [first?.property ?? 'kind']: first?.kind ?? 'static_token' },
              ]);
            }}
          >
            Add sign-in provider
          </Button>
          {changed ? (
            <Button
              variant="ghost"
              onClick={() => {
                kept.current = [];
                for (const index of providers.keys())
                  setOpen(rowPath(index), false);
                focusNext.current = addButton;
                onChange(
                  (filed === undefined
                    ? unsetConfigValue(value, ADMIN_PROVIDERS_PATH)
                    : setConfigValue(
                        value,
                        ADMIN_PROVIDERS_PATH,
                        cloneJson(filed),
                      )) as JsonObject,
                );
              }}
            >
              Undo changes to this list
            </Button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

/** Two words per provider for the review: "local, Shared token from X". */
export function describeProviders(value: unknown, locale: string): string {
  if (!Array.isArray(value) || value.length === 0) return 'None';
  return value
    .filter(isJsonObject)
    .map((provider) =>
      [
        provider.id,
        providerSummary(provider),
        ...Object.entries(provider)
          .filter(
            ([key]) =>
              !['id', 'kind', 'token_env', 'team_domain'].includes(key),
          )
          .map(
            ([key, entry]) =>
              `${configKeyLabel(key).toLowerCase()} ${formatSetting(`${ADMIN_PROVIDERS_PATH}[0].${key}`, entry, locale)}`,
          ),
      ]
        .filter((part) => typeof part === 'string' && part)
        .join(', '),
    )
    .join('; ');
}
