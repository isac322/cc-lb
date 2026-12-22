import { ChevronDown, ChevronUp, Plus, Trash2 } from 'lucide-react';
import { type ReactNode, useId } from 'react';
import {
  configKeyLabel,
  configSettingText,
  getConfigValue,
  resolveConfigFieldGuidance,
  resolveConfigSchema,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import { useLocale } from '../../lib/locale';
import { ValueRow } from '../kit/ValueRow';
import { Button, Notice } from '../ui/primitives';
import { Select } from '../ui/Select';
import { ScalarEditor } from './editors';
import {
  ConfigKey,
  focusField,
  IssueText,
  Risk,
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
  localError,
  missingProviderFields,
  overrideForPath,
  overrideSource,
  pathContains,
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
  help,
  children,
}: {
  label: string;
  help?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1">
      <span className="text-label text-text-muted">{label}</span>
      {children}
      {help ? (
        <span className="max-w-[65ch] text-caption text-text-faint">
          {help}
        </span>
      ) : null}
    </div>
  );
}

/** How administrators sign in: an ordered list, each entry one row. */
export function AdminProviders() {
  const { data, value, issues, canEdit, form, isOpen, setOpen, onChange } =
    useSettings();
  const { typing, setTyping, leaveField } = useSettings();
  const { effective: locale } = useLocale();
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
  const missing = changed ? missingProviderFields(data.schema, value) : [];
  const override = overrideForPath(data.overrides, ADMIN_PROVIDERS_PATH);
  const { text } = configSettingText(ADMIN_PROVIDERS_PATH);
  const write = (next: readonly JsonObject[]) =>
    onChange(setConfigValue(value, ADMIN_PROVIDERS_PATH, next) as JsonObject);
  const rowPath = (index: number) => `${ADMIN_PROVIDERS_PATH}[${index}]`;
  const move = (from: number, to: number) => {
    const next = [...providers];
    [next[from], next[to]] = [
      providers[to] as JsonObject,
      providers[from] as JsonObject,
    ];
    const [fromOpen, toOpen] = [isOpen(rowPath(from)), isOpen(rowPath(to))];
    setOpen(rowPath(from), toOpen);
    setOpen(rowPath(to), fromOpen);
    write(next);
  };
  const remove = (index: number) => {
    for (let row = index; row < providers.length; row += 1)
      setOpen(rowPath(row), isOpen(rowPath(row + 1)));
    write(providers.filter((_, position) => position !== index));
  };
  return (
    <div data-config-path={ADMIN_PROVIDERS_PATH} tabIndex={-1}>
      <p className="max-w-[75ch] pb-3 text-body-sm text-text-muted">
        {text?.help}{' '}
        {override
          ? `cc-lb runs with ${overrideSource(override)}; the list here applies only after you remove that.`
          : null}
      </p>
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
                  label:
                    configSettingText(fieldPath).text?.name ??
                    configKeyLabel(key),
                  help: resolveConfigFieldGuidance(fieldPath, info.description)
                    .description,
                  error: missing.includes(fieldPath)
                    ? 'Enter a value.'
                    : localError(fieldPath, info, current, locale),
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
            const editing = canEdit && (form || isOpen(path));
            return (
              <div
                key={index}
                data-config-path={path}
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
                      <div className="flex max-w-lg flex-col gap-3">
                        <LabelledField label="Type">
                          <Select
                            className="w-full max-w-xs"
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
                              const next = [...providers];
                              next[index] = {
                                [variant?.property ?? 'kind']: kind,
                                ...(provider.id === undefined
                                  ? {}
                                  : { id: provider.id }),
                              };
                              write(next);
                            }}
                          />
                        </LabelledField>
                        {fields.map((field) => (
                          <LabelledField
                            key={field.key}
                            label={
                              field.required
                                ? field.label
                                : `${field.label} (optional)`
                            }
                            help={field.help}
                          >
                            <ScalarEditor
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
                          {form ? null : (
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
                                else setOpen(path, false);
                              }}
                            >
                              Done
                            </Button>
                          )}
                          <Button
                            variant="ghost"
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
              </div>
            );
          })}
        </div>
      )}
      {canEdit ? (
        <div className="flex flex-wrap items-center gap-2 pt-3">
          <Button
            iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
            onClick={() => {
              const first = variants[0];
              const path = rowPath(providers.length);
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
              onClick={() =>
                onChange(
                  (filed === undefined
                    ? unsetConfigValue(value, ADMIN_PROVIDERS_PATH)
                    : setConfigValue(
                        value,
                        ADMIN_PROVIDERS_PATH,
                        cloneJson(filed),
                      )) as JsonObject,
                )
              }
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
