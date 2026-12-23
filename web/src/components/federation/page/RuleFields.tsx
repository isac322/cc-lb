// The rule form reads as one sentence in three groups: who signs in, what they
// become, and with which token and defaults.

import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { Plus, X } from 'lucide-react';
import {
  type FocusEvent,
  type ReactNode,
  useId,
  useMemo,
  useState,
} from 'react';
import type { FederationJitNameSource } from '../../../lib/api';
import { useUpstreams } from '../../../lib/queries';
import { DefaultPluginChainsSummary } from '../../plugins/DefaultPluginChainsEditor';
import { LimitsEditor } from '../../principals/LimitsEditor';
import { CheckboxInput } from '../../ui/NativeControls';
import {
  Button,
  buttonClassName,
  cx,
  Field,
  IconButton,
  INPUT_CLASS,
  Notice,
  SECTION_LINK_CLASS,
  ToggleSwitch,
} from '../../ui/primitives';
import { Select } from '../../ui/Select';
import {
  type Condition,
  type ConditionField,
  conditionIsBlank,
  isListField,
  listEntries,
  newCondition,
  type RuleDraft,
  type RuleErrors,
  splitList,
  suggestedRuleName,
  type TtlUnit,
  ttlSecs,
} from './drafts';
import { ChoiceList, Disclosure, type ShownErrors } from './parts';
import { countOf, durationWords } from './ruleWords';

const MONO_INPUT_CLASS = cx(INPUT_CLASS, 'font-mono text-data');

const CONDITIONS: Record<
  ConditionField,
  { label: string; placeholder: string; hint?: string }
> = {
  email_domain: { label: 'Email domain', placeholder: 'example.com' },
  email: { label: 'Email address', placeholder: 'alice@example.com' },
  groups_any: {
    label: 'In a group',
    placeholder: 'engineering',
    hint: 'One of the groups is enough. Press Enter to add more. Write each one exactly as the provider sends it.',
  },
  sub_exact: {
    label: 'Subject is',
    placeholder: 'repo:org/app:ref:refs/heads/main',
  },
  sub_prefix: { label: 'Subject starts with', placeholder: 'repo:org/' },
  audiences_any: {
    label: 'Audience',
    placeholder: 'cc-lb',
    hint: 'One is enough. Each must be an accepted audience of the identity provider.',
  },
  exact_claim: {
    label: 'Another claim',
    placeholder: 'example.com',
    hint: 'The claim must equal this value.',
  },
};
const CONDITION_FIELDS = Object.keys(CONDITIONS) as ConditionField[];

const NAME_SOURCES: readonly {
  value: FederationJitNameSource;
  label: string;
}[] = [
  { value: 'email', label: 'Email address' },
  { value: 'email_local', label: 'Email name, before the @' },
  { value: 'sub', label: 'Subject' },
];
const NAME_EXAMPLE: Record<FederationJitNameSource, string> = {
  email: 'ada@example.com',
  email_local: 'ada',
  sub: 'user-1001',
};

const TTL_UNITS: readonly { value: TtlUnit; label: string }[] = [
  { value: 'sec', label: 'seconds' },
  { value: 'min', label: 'minutes' },
  { value: 'hour', label: 'hour' },
];

function Group({
  title,
  description,
  children,
}: {
  title: string;
  description?: string;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div role="group" aria-labelledby={id} className="flex flex-col gap-3">
      <div className="flex flex-wrap items-baseline gap-x-3">
        <h3 id={id} className="text-title-card text-text">
          {title}
        </h3>
        {description ? (
          <span className="text-body text-text-faint">{description}</span>
        ) : null}
      </div>
      {children}
    </div>
  );
}

function ConditionRow({
  row,
  first,
  taken,
  error,
  disabled,
  onChange,
  onRemove,
  onBlur,
}: {
  row: Condition;
  first: boolean;
  /** Kinds other rows already use; only claims can repeat. */
  taken: ReadonlySet<ConditionField>;
  error: string | undefined;
  disabled: boolean;
  onChange: (next: Condition) => void;
  onRemove: () => void;
  onBlur: (event: FocusEvent) => void;
}) {
  const kind = CONDITIONS[row.field];
  const noteId = useId();
  const list = isListField(row.field);
  const invalid = error ? true : undefined;
  const addEntry = () =>
    onChange({ ...row, values: listEntries(row), value: '' });
  return (
    <li className="flex flex-col gap-1.5">
      {first ? null : <span className="text-body-sm text-text-faint">and</span>}
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-2 @sm:grid-cols-[10.5rem_minmax(0,1fr)_auto]">
        <Select
          aria-label={first ? 'Condition' : 'And condition'}
          className="col-span-2 w-full @sm:col-span-1"
          value={row.field}
          disabled={disabled}
          options={CONDITION_FIELDS.map((field) => ({
            value: field,
            label: CONDITIONS[field].label,
            disabled:
              field !== row.field &&
              field !== 'exact_claim' &&
              taken.has(field),
          }))}
          onChange={(next) => {
            const field = CONDITION_FIELDS.find((item) => item === next);
            if (!field || field === row.field) return;
            const fresh = newCondition(field);
            onChange({ ...fresh, id: row.id, value: row.value });
          }}
        />
        <div className="flex min-w-0 flex-col gap-1.5">
          <div className="flex min-w-0 gap-2">
            {row.field === 'exact_claim' ? (
              <Input
                aria-label="Claim name"
                aria-invalid={error && !row.claim.trim() ? true : undefined}
                aria-describedby={noteId}
                disabled={disabled}
                className={cx(MONO_INPUT_CLASS, 'basis-2/5')}
                placeholder="hd"
                value={row.claim}
                onBlur={onBlur}
                onChange={(event) =>
                  onChange({ ...row, claim: event.target.value })
                }
              />
            ) : null}
            <Input
              data-agent-secret=""
              aria-label={
                row.field === 'exact_claim' ? 'Claim value' : kind.label
              }
              aria-invalid={
                row.field === 'exact_claim' && !row.claim.trim()
                  ? undefined
                  : invalid
              }
              aria-describedby={noteId}
              disabled={disabled}
              className={
                row.field.startsWith('email') ? INPUT_CLASS : MONO_INPUT_CLASS
              }
              placeholder={
                list && row.values.length > 0 ? 'Add another' : kind.placeholder
              }
              value={row.value}
              onBlur={onBlur}
              onChange={(event) =>
                onChange({ ...row, value: event.target.value })
              }
              onKeyDown={(event) => {
                if (event.key !== 'Enter' || !list) return;
                event.preventDefault();
                if (row.value.trim()) addEntry();
              }}
            />
            {list && row.value.trim() ? (
              <Button
                disabled={disabled}
                aria-label={
                  row.field === 'groups_any' ? 'Add group' : 'Add audience'
                }
                onClick={addEntry}
              >
                Add
              </Button>
            ) : null}
          </div>
          {list && row.values.length > 0 ? (
            <ul className="flex flex-wrap gap-1.5">
              {row.values.map((value) => (
                <li
                  key={value}
                  className="flex min-w-0 items-center rounded-sm bg-raise-2 pl-2"
                >
                  <span className="min-w-0 font-mono text-data text-text [overflow-wrap:anywhere]">
                    {value}
                  </span>
                  <IconButton
                    label={`Remove ${row.field === 'groups_any' ? 'group' : 'audience'} ${value}`}
                    className="lg:h-7 lg:w-7"
                    disabled={disabled}
                    onClick={() =>
                      onChange({
                        ...row,
                        values: row.values.filter((item) => item !== value),
                      })
                    }
                  >
                    <X strokeWidth={1.75} />
                  </IconButton>
                </li>
              ))}
            </ul>
          ) : null}
          <span
            id={noteId}
            className={cx(
              'text-caption empty:hidden',
              error ? 'text-danger-text' : 'text-text-faint',
            )}
          >
            {error ?? kind.hint}
          </span>
        </div>
        <IconButton
          label={`Remove condition: ${kind.label}`}
          disabled={disabled}
          onClick={onRemove}
        >
          <X strokeWidth={1.75} />
        </IconButton>
      </div>
    </li>
  );
}

function UpstreamPicker({
  value,
  onChange,
  disabled,
}: {
  value: readonly string[];
  onChange: (next: string[]) => void;
  disabled: boolean;
}) {
  const query = useUpstreams();
  const upstreams = query.data?.upstreams ?? [];
  const unknown = value.filter(
    (id) => !upstreams.some((upstream) => upstream.id === id),
  );
  const toggle = (id: string) =>
    onChange(
      value.includes(id) ? value.filter((item) => item !== id) : [...value, id],
    );
  const labelId = useId();
  return (
    <div
      role="group"
      aria-labelledby={labelId}
      className="flex flex-col gap-1.5"
    >
      <span id={labelId} className="text-label text-text-muted">
        Upstreams they may use
      </span>
      {query.isError ? (
        <span className="flex flex-wrap items-center gap-x-2 text-body-sm text-danger-text">
          Could not load upstreams.
          <Button
            variant="ghost"
            disabled={disabled}
            onClick={() => void query.refetch()}
          >
            Retry
          </Button>
        </span>
      ) : query.isLoading ? (
        <span className="text-body-sm text-text-muted">Loading upstreams…</span>
      ) : upstreams.length === 0 && unknown.length === 0 ? (
        <span className="text-body-sm text-text-muted">
          No upstreams yet. New principals may use any you add.
        </span>
      ) : null}
      {upstreams.length + unknown.length > 0 ? (
        <ul className="grid max-h-56 grid-cols-1 gap-x-4 overflow-y-auto rounded-sm @sm:grid-cols-2">
          {[
            ...upstreams.map(({ id, name }) => ({ id, name, known: true })),
            ...unknown.map((id) => ({ id, name: id, known: false })),
          ].map(({ id, name, known }) => (
            <li key={id}>
              <label className="flex min-h-11 cursor-pointer items-center gap-2.5 text-body text-text lg:min-h-8">
                <CheckboxInput
                  className="size-4 shrink-0 accent-accent"
                  checked={value.includes(id)}
                  disabled={disabled}
                  onChange={() => toggle(id)}
                />
                <span className="min-w-0 [overflow-wrap:anywhere]">
                  {name}
                  {known || query.isLoading || query.isError ? null : (
                    <span className="text-text-faint"> (deleted)</span>
                  )}
                </span>
              </label>
            </li>
          ))}
        </ul>
      ) : null}
      <span className="text-caption text-text-faint">
        {value.length === 0
          ? 'None ticked: any upstream.'
          : `Only the ${countOf(value.length, 'upstream')} ticked.`}
      </span>
    </div>
  );
}

function defaultsSummary(draft: RuleDraft): string {
  const token = `Token lasts ${durationWords(ttlSecs(draft))}`;
  if (draft.mode === 'explicit_principal') return token;
  const models = splitList(draft.models);
  return [
    token,
    models.length > 0 ? `models ${models.join(', ')}` : 'any model',
    draft.upstreams.length > 0
      ? countOf(draft.upstreams.length, 'upstream')
      : 'any upstream',
    draft.limits.length > 0 ? countOf(draft.limits.length, 'cap') : 'no caps',
  ].join(', ');
}

export interface RuleFieldsProps {
  draft: RuleDraft;
  onChange: (patch: Partial<RuleDraft>) => void;
  errors: RuleErrors;
  shown: ShownErrors;
  issuerName: string;
  /** `null` while the list is loading or cannot be read. */
  principals: readonly { id: string; name: string; kind: string }[] | null;
  disabled?: boolean;
  /** Existing rules must keep a name; new ones can take the suggestion. */
  nameRequired?: boolean;
  /** Another rule that matches exactly the same people. */
  twin?: string;
  /** New rules can start switched off; existing ones use their switch. */
  showEnabled?: boolean;
}

const PRINCIPAL_KINDS: Record<string, string> = {
  human: 'Person',
  service: 'Service',
  break_glass: 'Admin client',
};

export function RuleFields({
  draft,
  onChange,
  errors,
  shown,
  issuerName,
  principals,
  disabled = false,
  nameRequired = false,
  twin,
  showEnabled = false,
}: RuleFieldsProps) {
  const ttlError = shown.show('ttl', errors.ttl);
  const [defaultsOpen, setDefaultsOpen] = useState(false);
  const setRow = (next: Condition) =>
    onChange({
      conditions: draft.conditions.map((row) =>
        row.id === next.id ? next : row,
      ),
    });
  const taken = new Set(draft.conditions.map((row) => row.field));
  const spare = CONDITION_FIELDS.find(
    (field) => field === 'exact_claim' || !taken.has(field),
  );
  const byEmail = taken.has('email') || taken.has('email_domain');
  const jit = draft.mode === 'jit_human';
  const principalOptions = useMemo(
    () =>
      (principals ?? []).map(({ id, name, kind }) => ({
        value: id,
        label: name,
        hint: PRINCIPAL_KINDS[kind] ?? kind,
      })),
    [principals],
  );
  return (
    <div className="@container flex flex-col gap-8">
      <Group title="Who" description={`signs in through ${issuerName}`}>
        {draft.conditions.length > 0 ? (
          <ul className="flex flex-col gap-2">
            {draft.conditions.map((row, index) => (
              <ConditionRow
                key={row.id}
                row={row}
                first={index === 0}
                taken={taken}
                disabled={disabled}
                error={shown.show(
                  `condition-${row.id}`,
                  errors.conditions[row.id],
                )}
                onBlur={(event) => shown.touch(`condition-${row.id}`, event)}
                onChange={setRow}
                onRemove={() =>
                  onChange({
                    conditions: draft.conditions.filter(
                      ({ id }) => id !== row.id,
                    ),
                  })
                }
              />
            ))}
          </ul>
        ) : (
          <Notice tone="warning" title="Everyone is let in">
            Without a condition, every valid token from {issuerName} is
            accepted.
          </Notice>
        )}
        {twin ? (
          <Notice tone="warning" title={`“${twin}” has the same conditions`}>
            When two rules match equally well, cc-lb refuses the sign-in.
          </Notice>
        ) : null}
        <Button
          variant="ghost"
          className="-ml-3 self-start"
          iconLeft={<Plus strokeWidth={1.75} />}
          disabled={disabled}
          onClick={() => {
            if (!spare) return;
            onChange({
              conditions: [...draft.conditions, newCondition(spare)],
            });
          }}
        >
          Add condition
        </Button>
        {byEmail || draft.allowUnverifiedEmail ? (
          <ToggleSwitch
            label="Accept unverified email"
            description="Turn on only if your provider checks emails itself but does not say so in the token, as Cloudflare Access does."
            disabled={disabled}
            checked={draft.allowUnverifiedEmail}
            onChange={(event) =>
              onChange({ allowUnverifiedEmail: event.target.checked })
            }
          />
        ) : null}
        {taken.has('sub_exact') || draft.allowFallbackSubject ? (
          <>
            <ToggleSwitch
              label="Accept the fallback subject"
              description={
                jit
                  ? 'Only for rules with one shared principal.'
                  : 'For tokens with an empty subject, when the identity provider has a fallback subject claim.'
              }
              disabled={disabled || jit}
              checked={!jit && draft.allowFallbackSubject}
              onChange={(event) =>
                onChange({ allowFallbackSubject: event.target.checked })
              }
            />
            {errors.fallback ? (
              <p role="alert" className="text-caption text-danger-text">
                {errors.fallback}
              </p>
            ) : null}
          </>
        ) : null}
      </Group>

      <Group title="Becomes">
        <ChoiceList
          ariaLabel="Principal"
          value={draft.mode}
          disabled={disabled}
          onChange={(mode) =>
            onChange(
              mode === 'jit_human'
                ? { mode, allowFallbackSubject: false }
                : { mode },
            )
          }
          options={[
            {
              value: 'jit_human',
              label: 'Their own principal',
              description:
                'For people. cc-lb creates one at the first sign-in, with its own usage, keys and caps.',
            },
            {
              value: 'explicit_principal',
              label: 'One shared principal',
              description:
                'For workloads. Everyone who matches acts as a principal you choose.',
            },
          ]}
        />
        {jit ? (
          <div className="grid grid-cols-1 gap-x-4 gap-y-4 @sm:grid-cols-2">
            <Field label="Name them by">
              <Select
                id="fed-rule-name-source"
                className="w-full"
                disabled={disabled}
                value={draft.nameSource}
                options={NAME_SOURCES}
                onChange={(next) => {
                  const source = NAME_SOURCES.find(
                    ({ value }) => value === next,
                  );
                  if (source) onChange({ nameSource: source.value });
                }}
              />
            </Field>
            <Field label="Name prefix (optional)">
              <Input
                id="fed-rule-name-prefix"
                className={INPUT_CLASS}
                disabled={disabled}
                placeholder="sso-"
                value={draft.namePrefix}
                onChange={(event) =>
                  onChange({ namePrefix: event.target.value })
                }
              />
            </Field>
            <p className="-mt-2 text-caption text-text-faint @sm:col-span-2">
              For example “{draft.namePrefix.trim()}
              {NAME_EXAMPLE[draft.nameSource]}”. If the name is taken, cc-lb
              adds 8 characters to it.
            </p>
          </div>
        ) : principals?.length === 0 ? (
          <Notice
            title="No principals yet"
            action={
              <Link to="/principals" className={buttonClassName()}>
                Create principal
              </Link>
            }
          >
            Create the principal that these sign-ins should act as.
          </Notice>
        ) : (
          <Field
            label="Principal"
            required
            error={shown.show('target', errors.target)}
          >
            <Select
              id="fed-rule-principal"
              className="w-full"
              required
              disabled={disabled || principals === null}
              aria-invalid={Boolean(shown.show('target', errors.target))}
              placeholder={
                principals === null
                  ? 'Principals are not loaded'
                  : 'Choose a principal'
              }
              value={draft.targetPrincipalId}
              options={
                draft.targetPrincipalId &&
                !principals?.some(({ id }) => id === draft.targetPrincipalId)
                  ? [
                      ...principalOptions,
                      {
                        value: draft.targetPrincipalId,
                        label: `${draft.targetPrincipalId}${principals ? ' (deleted)' : ''}`,
                      },
                    ]
                  : principalOptions
              }
              onChange={(targetPrincipalId) => onChange({ targetPrincipalId })}
            />
          </Field>
        )}
      </Group>

      <Disclosure
        title="With"
        summary={defaultsSummary(draft)}
        open={defaultsOpen || Boolean(ttlError)}
        onOpenChange={setDefaultsOpen}
      >
        <div
          role="group"
          aria-label="Token lifetime"
          className="flex flex-col gap-1.5"
        >
          <span className="text-label text-text-muted">Token lasts</span>
          <div className="grid grid-cols-[minmax(0,6rem)_minmax(0,8rem)] gap-2">
            <Input
              id="fed-rule-ttl"
              type="number"
              min={1}
              aria-label="Token lifetime"
              aria-invalid={ttlError ? true : undefined}
              aria-describedby="fed-rule-ttl-note"
              className={INPUT_CLASS}
              disabled={disabled}
              value={draft.ttl}
              onBlur={(event) => shown.touch('ttl', event)}
              onChange={(event) => onChange({ ttl: event.target.value })}
            />
            <Select
              aria-label="Unit"
              className="w-full"
              disabled={disabled}
              value={draft.ttlUnit}
              options={TTL_UNITS}
              onChange={(next) => {
                const unit = TTL_UNITS.find(({ value }) => value === next);
                if (unit) onChange({ ttlUnit: unit.value });
              }}
            />
          </div>
          <span
            id="fed-rule-ttl-note"
            className={cx(
              'text-caption',
              ttlError ? 'text-danger-text' : 'text-text-faint',
            )}
          >
            {ttlError ??
              'At most 1 hour. Clients fetch a new one by themselves.'}
          </span>
        </div>
        {jit ? (
          <>
            <p className="max-w-[60ch] text-body-sm text-text-muted">
              The rest is copied to each principal when it is created. Changing
              it here does not change principals that already exist.
            </p>
            <Field
              label="Models they may use"
              hint="Separate with commas; * matches anything. Empty: any model."
            >
              <Input
                id="fed-rule-models"
                className={MONO_INPUT_CLASS}
                disabled={disabled}
                placeholder="claude-*"
                value={draft.models}
                onChange={(event) => onChange({ models: event.target.value })}
              />
            </Field>
            <UpstreamPicker
              value={draft.upstreams}
              disabled={disabled}
              onChange={(upstreams) => onChange({ upstreams })}
            />
            <div
              role="group"
              aria-label="Caps"
              className="flex flex-col gap-1.5"
            >
              <span className="text-label text-text-muted">Caps</span>
              <LimitsEditor
                value={draft.limits}
                disabled={disabled}
                onChange={(limits) => onChange({ limits })}
              />
            </div>
            <DefaultPluginChainsSummary
              editAction={
                <Link
                  to="/plugins"
                  search={{ tab: 'defaults' } as never}
                  className={SECTION_LINK_CLASS}
                >
                  Edit defaults
                </Link>
              }
            />
          </>
        ) : null}
      </Disclosure>

      <Field
        label={nameRequired ? 'Rule name' : 'Rule name (optional)'}
        required={nameRequired}
        hint={
          nameRequired || draft.name.trim()
            ? undefined
            : draft.conditions.some(conditionIsBlank)
              ? 'Left empty, it is named after its first condition.'
              : `Left empty, it is called “${suggestedRuleName(draft, issuerName)}”.`
        }
        error={shown.show('name', errors.name)}
      >
        <Input
          id="fed-rule-name"
          className={INPUT_CLASS}
          disabled={disabled}
          aria-invalid={shown.show('name', errors.name) ? true : undefined}
          placeholder="Employees"
          value={draft.name}
          onBlur={(event) => shown.touch('name', event)}
          onChange={(event) => onChange({ name: event.target.value })}
        />
      </Field>
      {showEnabled ? (
        <ToggleSwitch
          label="Turn the rule on"
          description="A rule that is off lets nobody in."
          disabled={disabled}
          checked={draft.enabled}
          onChange={(event) => onChange({ enabled: event.target.checked })}
        />
      ) : null}
    </div>
  );
}
