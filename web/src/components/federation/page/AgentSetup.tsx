// "Automated setup": the few answers only a person has, then a prompt that lets
// their coding agent do the rest, at the provider and in cc-lb.
import { Input } from '@ui-sdk/react/input';
import { Radio, RadioGroup } from '@ui-sdk/react/radio';
import type { ReactNode } from 'react';
import {
  cx,
  Field,
  INPUT_CLASS,
  Section,
  SegmentedControl,
} from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { accountHost } from '../consoleSteps';
import type { AdminIdpPreset } from '../setupGenerators';
import {
  type Condition,
  type ConditionField,
  type IssuerDraft,
  newCondition,
  type RuleDraft,
  type RuleErrors,
} from './drafts';
import { PRESET_GUIDES } from './presets';

const MONO_INPUT_CLASS = cx(INPUT_CLASS, 'font-mono text-data');

export function accountError(
  preset: AdminIdpPreset,
  account: string,
): string | undefined {
  const host = accountHost(account);
  if (!host || (preset !== 'okta' && preset !== 'entra_id')) return undefined;
  if (preset === 'entra_id' && /^[0-9a-f-]{36}$/.test(host)) return undefined;
  if (/^[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(host)) return undefined;
  return preset === 'okta'
    ? 'Enter the whole address, such as company.okta.com'
    : 'Enter a domain, such as company.com, or the tenant ID';
}

export function ProviderTiles({
  value,
  onChange,
}: {
  value: AdminIdpPreset;
  onChange: (preset: AdminIdpPreset) => void;
}) {
  return (
    <div className="@container">
      <RadioGroup
        aria-label="Identity provider"
        value={value}
        onValueChange={(next) => {
          const guide = PRESET_GUIDES.find(({ id }) => id === next);
          if (guide && guide.id !== value) onChange(guide.id);
        }}
        loop
        className="grid grid-cols-1 gap-2 @[18rem]:grid-cols-2 @xl:grid-cols-3"
      >
        {PRESET_GUIDES.map(({ id, name }) => (
          <Radio
            key={id}
            value={id}
            className={cx(
              'gate-quiet flex min-h-13 min-w-0 items-center rounded-xs bg-raise px-4 py-2 text-left text-body font-medium transition-colors',
              'focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              id === value
                ? 'text-text'
                : 'text-text-muted hover:bg-raise-2 hover:text-text',
            )}
          >
            <span className="min-w-0">{name}</span>
          </Radio>
        ))}
      </RadioGroup>
    </div>
  );
}

/**
 * The one condition a question fills in. Null once the conditions were changed
 * under "More options", so a question never overwrites them.
 */
function askedCondition(
  rule: RuleDraft,
  field: ConditionField,
  claim = '',
): Condition | null {
  const [only, ...rest] = rule.conditions;
  if (!only || rest.length > 0) return null;
  if (only.field === field && only.claim === claim) return only;
  return only.value.trim() || only.values.length > 0 ? null : only;
}

function WhoField({
  label,
  hint,
  placeholder,
  field,
  claim = '',
  mono = false,
  rule,
  errors,
  onRule,
}: {
  label: string;
  hint?: string;
  placeholder: string;
  field: ConditionField;
  claim?: string;
  mono?: boolean;
  rule: RuleDraft;
  errors: RuleErrors;
  onRule: (patch: Partial<RuleDraft>) => void;
}) {
  const asked = askedCondition(rule, field, claim);
  if (!asked) {
    return (
      <p className="self-center text-body text-text-muted">
        Set who may sign in under More options.
      </p>
    );
  }
  const error = errors.conditions[asked.id];
  return (
    <Field label={label} hint={hint} error={error}>
      <Input
        data-agent-secret=""
        value={asked.value}
        placeholder={placeholder}
        spellCheck={false}
        autoCapitalize="none"
        aria-invalid={error ? true : undefined}
        className={mono ? MONO_INPUT_CLASS : INPUT_CLASS}
        onChange={(event) =>
          onRule({
            conditions: [
              {
                ...newCondition(field, { claim, value: event.target.value }),
                id: asked.id,
              },
            ],
          })
        }
      />
    </Field>
  );
}

/** Without a rule, some providers leave nothing to ask. */
export function hasQuestions(
  preset: AdminIdpPreset,
  ruleLater: boolean,
): boolean {
  return (
    !ruleLater ||
    preset === 'okta' ||
    preset === 'entra_id' ||
    preset === 'custom_oidc'
  );
}

/**
 * Only what neither the agent nor the provider can know. The prompt below
 * leaves out an unusable value at once, so its error shows at once too.
 */
export function AgentQuestions({
  preset,
  account,
  onAccount,
  issuer,
  onIssuer,
  issuerError,
  rule,
  onRule,
  ruleErrors,
  ruleLater,
  principals,
  addresses,
}: {
  preset: AdminIdpPreset;
  account: string;
  onAccount: (account: string) => void;
  issuer: IssuerDraft;
  onIssuer: (patch: Partial<IssuerDraft>) => void;
  issuerError: string | undefined;
  rule: RuleDraft;
  onRule: (patch: Partial<RuleDraft>) => void;
  ruleErrors: RuleErrors;
  ruleLater: boolean;
  principals: readonly { id: string; name: string }[] | null;
  /** The addresses of cc-lb that the page could not work out by itself. */
  addresses: ReactNode;
}) {
  const who = { rule, onRule, errors: ruleErrors };
  const shared = rule.mode === 'explicit_principal';

  const accountField = (label: string, placeholder: string, hint?: string) => {
    const error = accountError(preset, account);
    return (
      <Field label={label} hint={hint} error={error}>
        <Input
          value={account}
          placeholder={placeholder}
          spellCheck={false}
          autoCapitalize="none"
          aria-invalid={error ? true : undefined}
          className={MONO_INPUT_CLASS}
          onChange={(event) => onAccount(event.target.value)}
        />
      </Field>
    );
  };
  const emailDomain = (
    <WhoField
      {...who}
      label="Company email domain"
      hint="Everyone at this domain may sign in."
      placeholder="company.com"
      field="email_domain"
    />
  );
  const principal = shared ? (
    <Field label="Acts as">
      <Select
        className="w-full"
        disabled={!principals?.length}
        placeholder={
          principals === null
            ? 'Principals are not loaded'
            : principals.length === 0
              ? 'No principals yet'
              : 'Choose a principal'
        }
        value={rule.targetPrincipalId}
        options={(principals ?? []).map(({ id, name }) => ({
          value: id,
          label: name,
        }))}
        onChange={(targetPrincipalId) => onRule({ targetPrincipalId })}
      />
    </Field>
  ) : null;

  const questions = (): ReactNode => {
    switch (preset) {
      case 'google_workspace':
        return ruleLater ? null : emailDomain;
      case 'cloudflare_access':
        return ruleLater ? null : (
          <WhoField
            {...who}
            label="Access subject"
            hint="The exact sub value of the person's Access token."
            placeholder="7335d417-61da-459d-899c-0a01c76a2f94"
            field="sub_exact"
            mono
          />
        );
      case 'okta':
        return (
          <>
            {accountField('Okta address', 'company.okta.com')}
            {ruleLater ? null : emailDomain}
          </>
        );
      case 'entra_id':
        return accountField(
          'Tenant domain or ID',
          'company.com',
          !ruleLater && askedCondition(rule, 'exact_claim', 'tid')
            ? 'Everyone in this tenant may sign in.'
            : undefined,
        );
      case 'github_actions':
        return ruleLater ? null : (
          <>
            <WhoField
              {...who}
              label="Repository"
              placeholder="owner/repository"
              field="exact_claim"
              claim="repository"
              mono
            />
            {principal}
          </>
        );
      case 'custom_oidc': {
        return (
          <>
            <Field label="Issuer URL" error={issuerError}>
              <Input
                value={issuer.issuerUrl}
                placeholder="https://idp.example.com"
                spellCheck={false}
                autoCapitalize="none"
                aria-invalid={issuerError ? true : undefined}
                className={MONO_INPUT_CLASS}
                onChange={(event) =>
                  onIssuer({ issuerUrl: event.target.value })
                }
              />
            </Field>
            {ruleLater ? null : shared ? (
              <WhoField
                {...who}
                label="Workload subject"
                hint="The exact sub value of its token."
                placeholder="system:serviceaccount:team:app"
                field="sub_exact"
                mono
              />
            ) : (
              emailDomain
            )}
            {ruleLater ? null : principal}
          </>
        );
      }
    }
  };

  return (
    <Section title="2. Fill in what you know (optional)">
      <div className="flex flex-col gap-5">
        {preset === 'custom_oidc' && !ruleLater ? (
          <SegmentedControl
            ariaLabel="Who signs in"
            className="self-start"
            value={shared ? 'workloads' : 'people'}
            onChange={(next) =>
              onRule(
                next === 'workloads'
                  ? {
                      mode: 'explicit_principal',
                      conditions: [newCondition('sub_exact')],
                    }
                  : {
                      mode: 'jit_human',
                      conditions: [newCondition('email_domain')],
                    },
              )
            }
            options={[
              { value: 'people', label: 'People' },
              { value: 'workloads', label: 'Workloads' },
            ]}
          />
        ) : null}
        <div className="grid grid-cols-1 gap-x-4 gap-y-5 sm:grid-cols-2">
          {questions()}
          {addresses}
        </div>
      </div>
    </Section>
  );
}
