// "Add identity provider": by default a prompt for the operator's agent, or by
// hand in steps. Both work on the same details, so switching keeps them.
import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { Check, ChevronLeft, ChevronRight, Copy } from 'lucide-react';
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { FederationIssuer } from '../../../lib/api';
import { normalizeAuthorityUrl } from '../../../lib/federationRuleSummary';
import { resolveDefaultProxyOrigin } from '../../../lib/proxyOrigin';
import {
  useCreateFederationIssuer,
  useCreateFederationRule,
  useStatus,
} from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { CodeBlock } from '../../kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { StepList } from '../../kit/StepList';
import { DetailRow, DetailRows } from '../../ui/DetailPane';
import { DocumentFrame } from '../../ui/PageFrame';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  SECTION_LINK_CLASS,
  Section,
  ToggleSwitch,
} from '../../ui/primitives';
import { Tabs, tabPanelProps } from '../../ui/Tabs';
import {
  type AdminIdpPreset,
  type AdminSetupInput,
  accountIssuerUrl,
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  IDP_PRESETS,
  resolveEffectiveJwksUri,
  validateEndpointInput,
} from '../setupGenerators';
import { AgentQuestions, accountError, ProviderTiles } from './AgentSetup';
import {
  type ConditionField,
  claimsOf,
  conditionIsBlank,
  createRuleBody,
  hasConditionValue,
  hasRuleErrors,
  type IssuerDraft,
  issuerBody,
  issuerErrors,
  mergeDraft,
  newCondition,
  type RuleDraft,
  ruleErrors,
  sameValue,
  splitList,
  suggestedRuleName,
  templateOf,
  ttlSecs,
} from './drafts';
import { RulePreview } from './EditorDrawers';
import { errorText } from './errors';
import { IssuerFields } from './IssuerFields';
import { Disclosure, focusFirstError, useShownErrors } from './parts';
import { PRESET_GUIDES, type PresetGuide, presetDrafts } from './presets';
import { RuleFields } from './RuleFields';
import { countOf } from './ruleWords';
import type { FederationData } from './useFederationData';

type Step = 'provider' | 'details' | 'finish';
type Ending = 'here' | 'commands';
export type AddPath = 'agent' | 'manual';

const STEPS: readonly { id: Step; label: string }[] = [
  { id: 'provider', label: 'Provider' },
  { id: 'details', label: 'Details' },
  { id: 'finish', label: 'Finish' },
];
const PANEL_FOCUS_CLASS =
  'rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-4';
const GUARDED_SEARCH = ['tab', 'selectedId'] as const;

const SNIPPET_WORDS: Record<
  string,
  { title: string; description: string; file: string }
> = {
  'admin-api': {
    title: 'Add the provider and its rule',
    description:
      'Creates the identity provider if its address is not known yet, then the rule. It never overwrites another provider.',
    file: 'Setup script (curl and jq)',
  },
  'toml-seed': {
    title: 'Or declare them in cc-lb.toml',
    description:
      'cc-lb creates them at startup if they are missing. Later changes made in this console win.',
    file: 'cc-lb.toml',
  },
  'verify-exchange': {
    title: 'Check that a sign-in works',
    description:
      'Shows the signing keys and exchanges a token from your provider. No token is printed.',
    file: 'Check (curl and jq)',
  },
  'rotate-key': {
    title: 'Rotate the signing key, only if you mean to',
    description:
      'Not needed for the setup. Tokens already handed out keep working until they expire.',
    file: 'Rotation (curl and jq)',
  },
};

/** What the commands say when they leave the rule for later. */
const RULE_LATER_WORDS: typeof SNIPPET_WORDS = {
  'admin-api': {
    title: 'Add the provider',
    description:
      'Creates the identity provider if its address is not known yet. It adds no rule.',
    file: 'Setup script (curl and jq)',
  },
  'toml-seed': {
    title: 'Or declare it in cc-lb.toml',
    description:
      'cc-lb creates it at startup if it is missing. Later changes made in this console win.',
    file: 'cc-lb.toml',
  },
};

/** The check, while the provider or its rule is off or missing. */
const NOT_LIVE_WORDS: typeof SNIPPET_WORDS = {
  'verify-exchange': {
    title: 'Check the signing keys',
    description:
      'Shows the keys cc-lb signs with. The token exchange after that is refused until the provider and a rule are on.',
    file: 'Check (curl and jq)',
  },
};

const OPEN_VALUES: Record<ConditionField, string> = {
  email_domain: '<your-company.com>',
  email: '<person@your-company.com>',
  groups_any: '<group>',
  sub_exact: '<subject>',
  sub_prefix: '<start-of-subject>',
  audiences_any: '<audience>',
  exact_claim: '<value>',
};
const OPEN_CLAIM_VALUES: Record<string, string> = {
  tid: '<tenant-id>',
  repository: '<owner>/<repo>',
};

/** The claims as the generators take them; what is blank stays visibly open. */
function claimInput(
  rule: RuleDraft,
): Pick<AdminSetupInput, 'matchHint' | 'allowUnrestricted'> {
  if (rule.conditions.length === 0) return { allowUnrestricted: true };
  const claims = claimsOf({
    ...rule,
    conditions: rule.conditions.map((row) =>
      hasConditionValue(row)
        ? row
        : {
            ...row,
            claim: row.claim.trim() || '<claim>',
            value:
              OPEN_CLAIM_VALUES[row.claim.trim()] ?? OPEN_VALUES[row.field],
          },
    ),
  });
  const filled = Object.fromEntries(
    Object.entries(claims).filter(([, value]) =>
      Array.isArray(value)
        ? value.length > 0
        : value && typeof value === 'object'
          ? Object.keys(value).length > 0
          : Boolean(value),
    ),
  );
  return { matchHint: JSON.stringify(filled) };
}

function ProviderStep({
  chosen,
  existing,
  onChoose,
}: {
  chosen: AdminIdpPreset | null;
  existing: ReactNode;
  onChoose: (guide: PresetGuide) => void;
}) {
  return (
    <Section title={'Which sign\u2011in do you use?'} subtitle={existing}>
      <ul className="-mx-3 flex flex-col">
        {PRESET_GUIDES.map((guide) => (
          <li
            key={guide.id}
            className="border-b border-border-row last:border-b-0"
          >
            <button
              type="button"
              aria-pressed={chosen === guide.id}
              onClick={() => onChoose(guide)}
              className="flex min-h-14 w-full cursor-pointer items-center gap-4 rounded-sm px-3 py-2.5 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
            >
              <span className="min-w-0 flex-1">
                <span className="block text-body font-medium text-text">
                  {guide.name}
                </span>
                <span className="block text-body-sm text-text-muted">
                  {guide.audience}
                </span>
              </span>
              {chosen === guide.id ? (
                <span className="text-body-sm text-text-muted">Chosen</span>
              ) : null}
              <ChevronRight
                aria-hidden="true"
                strokeWidth={1.75}
                className="size-4 shrink-0 text-text-faint"
              />
            </button>
          </li>
        ))}
      </ul>
    </Section>
  );
}

function CopyButton({
  text,
  label,
  noun,
  onCopied,
}: {
  text: string;
  label: string;
  noun: string;
  onCopied: () => void;
}) {
  const { copied, copy } = useCopyButton();
  return (
    <Button
      variant="primary"
      className="self-start"
      iconLeft={
        copied ? <Check strokeWidth={1.75} /> : <Copy strokeWidth={1.75} />
      }
      onClick={() => {
        void copy(text, noun).then((ok) => {
          if (ok) onCopied();
        });
      }}
    >
      {copied ? 'Copied' : label}
    </Button>
  );
}

export function AddProvider({
  initialPath,
  data,
  canCreate,
  onLeave,
}: {
  initialPath: AddPath;
  data: FederationData;
  canCreate: boolean;
  /** Back to the page, on the given provider if there is one. */
  onLeave: (issuerId?: string) => void;
}) {
  const createIssuer = useCreateFederationIssuer();
  const createRule = useCreateFederationRule();
  const statusQuery = useStatus();
  const pending = createIssuer.isPending || createRule.isPending;

  const [path, setPath] = useState<AddPath>(initialPath);
  const [preset, setPreset] = useState<AdminIdpPreset | null>(
    initialPath === 'agent' ? 'google_workspace' : null,
  );
  const [account, setAccount] = useState('');
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [commandsOpen, setCommandsOpen] = useState(false);
  const [step, setStep] = useState<Step>('provider');
  const [ending, setEnding] = useState<Ending>(canCreate ? 'here' : 'commands');
  const [start, setStart] = useState(() =>
    presetDrafts(preset ?? 'custom_oidc'),
  );
  const [issuer, setIssuer] = useState<IssuerDraft>(start.issuer);
  const [rule, setRule] = useState<RuleDraft>(start.rule);
  const [ruleLater, setRuleLater] = useState(false);
  const [created, setCreated] = useState<FederationIssuer | null>(null);
  /** Blank required fields count as errors once the user came back to fill them. */
  const [strict, setStrict] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [handedOver, setHandedOver] = useState(false);
  const [adminUrl, setAdminUrl] = useState(() => window.location.origin);
  const [typedProxyUrl, setProxyUrl] = useState<string | null>(null);
  const proxyUrl =
    typedProxyUrl ??
    resolveDefaultProxyOrigin(statusQuery.data?.public_proxy_url);

  const issuerShown = useShownErrors();
  const ruleShown = useShownErrors();
  const detailsRef = useRef<HTMLDivElement>(null);
  const stepRef = useRef<HTMLDivElement>(null);
  const firstRender = useRef(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: focus follows the step.
  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    stepRef.current?.focus({ preventScroll: true });
    window.scrollTo({ top: 0 });
  }, [step]);

  const guard = useDirtyGuard({
    dirty:
      !handedOver &&
      !(
        sameValue(issuer, start.issuer) &&
        sameValue(rule, start.rule) &&
        !ruleLater &&
        !account.trim()
      ),
    searchKeys: GUARDED_SEARCH,
  });

  const guide = PRESET_GUIDES.find(({ id }) => id === preset);
  const issuers = data.issuersQuery.data?.issuers;
  const rules = data.rulesQuery.data?.rules;
  const existing = data.issuersQuery.isError
    ? 'The identity providers you already have could not be loaded.'
    : !issuers
      ? undefined
      : issuers.length === 0
        ? 'This is the first one.'
        : `You already have ${countOf(issuers.length, 'identity provider')}${
            data.rulesQuery.isError
              ? ', rules could not be loaded'
              : rules
                ? ` and ${countOf(rules.length, 'rule')}`
                : ''
          }.`;
  const knownIssuerUrl =
    issuer.issuerUrl.trim() || (preset && accountIssuerUrl(preset, account));
  const twin = knownIssuerUrl
    ? issuers?.find(
        (other) =>
          other.id !== created?.id &&
          normalizeAuthorityUrl(other.issuer_url) ===
            normalizeAuthorityUrl(knownIssuerUrl),
      )
    : undefined;

  // Choosing again replaces only what is still as the last choice left it.
  // Conditions stay only between providers that are asked the same question.
  const pick = (id: AdminIdpPreset, by: AddPath = path) => {
    if (id === preset) return;
    const next = presetDrafts(id);
    // The agent path asks for the email domain, not for a subject.
    if (by === 'agent' && id === 'cloudflare_access') {
      next.rule = {
        ...next.rule,
        conditions: [newCondition('email_domain')],
      };
    }
    const merged = {
      ...mergeDraft(start.rule, rule, next.rule).draft,
      // Accepted for one provider, never for the next one.
      allowUnverifiedEmail: next.rule.allowUnverifiedEmail,
    };
    const byClaim = [...rule.conditions, ...next.rule.conditions].some(
      ({ field }) => field === 'exact_claim',
    );
    setIssuer(mergeDraft(start.issuer, issuer, next.issuer).draft);
    setRule(
      byClaim || rule.mode !== next.rule.mode
        ? {
            ...merged,
            conditions: next.rule.conditions,
            mode: next.rule.mode,
          }
        : merged,
    );
    setStart(next);
    setPreset(id);
    setAccount('');
  };
  const choose = ({ id }: PresetGuide) => {
    pick(id);
    setStep('details');
  };
  const switchPath = (next: AddPath) => {
    // By hand there is no question about the account, only the issuer URL.
    const issuerUrl = preset && accountIssuerUrl(preset, account);
    if (next === 'manual' && issuerUrl && !issuer.issuerUrl.trim()) {
      setIssuer({ ...issuer, issuerUrl });
    }
    if (next === 'agent') {
      if (!preset) pick('google_workspace', next);
      else if (
        preset === 'cloudflare_access' &&
        rule.conditions.length === 1 &&
        rule.conditions.every(conditionIsBlank)
      ) {
        setRule({ ...rule, conditions: [newCondition('email_domain')] });
      }
    }
    setPath(next);
  };

  const audiences = splitList(issuer.audiences);
  const typedIssuerErrors = issuerErrors(issuer, { allowBlank: true });
  const typedRuleErrors = ruleErrors(rule, {
    audiences,
    allowBlank: true,
    github: preset === 'github_actions',
  });
  const allIssuerErrors = issuerErrors(issuer);
  const allRuleErrors = ruleErrors(rule, {
    audiences,
    github: preset === 'github_actions',
  });
  const mistyped =
    Object.values(typedIssuerErrors).some(Boolean) ||
    (!ruleLater && hasRuleErrors(typedRuleErrors));
  const missingRule = ruleLater
    ? []
    : [
        ...(rule.conditions.some(
          (row) =>
            conditionIsBlank(row) ||
            (row.field === 'exact_claim' && !row.value.trim()),
        )
          ? ['who signs in']
          : []),
        ...(allRuleErrors.target ? ['the shared principal'] : []),
      ];
  const missing = [
    ...(allIssuerErrors.name ? ['a name'] : []),
    ...(issuer.issuerUrl.trim() ? [] : ['the issuer URL']),
    ...(audiences.length > 0 ? [] : ['an accepted audience']),
    ...missingRule,
  ];

  const showMistakes = () => {
    issuerShown.showAll();
    ruleShown.showAll();
    focusFirstError(detailsRef.current);
  };
  // Blanks may stay: an agent can ask for them. Wrong values may not.
  const toFinish = () => {
    if (mistyped) showMistakes();
    else setStep('finish');
  };
  const backToDetails = () => {
    setStrict(true);
    setStep('details');
    issuerShown.showAll();
    ruleShown.showAll();
    requestAnimationFrame(() => focusFirstError(detailsRef.current));
  };

  const presetId = preset ?? 'custom_oidc';
  const jwksFromPreset = issuer.issuerUrl.trim()
    ? resolveEffectiveJwksUri(IDP_PRESETS[presetId], issuer.issuerUrl)
    : null;

  const create = async () => {
    setError(null);
    let target = created;
    try {
      if (!target) {
        const body = issuerBody(issuer);
        target = await createIssuer.mutateAsync({
          ...body,
          jwks_uri: body.jwks_uri ?? (body.inline_jwks ? null : jwksFromPreset),
        });
        setCreated(target);
      }
    } catch (cause) {
      setError(errorText(cause, 'Could not add the identity provider.'));
      return;
    }
    if (!ruleLater) {
      try {
        await createRule.mutateAsync(createRuleBody(rule, target));
      } catch (cause) {
        setError(
          `${target.name} was added, but its rule was not, so nobody can sign in yet. ${errorText(cause, 'The rule could not be saved.')}`,
        );
        return;
      }
    }
    toast.success(
      `Added ${target.name}${target.enabled ? '' : ', turned off'}${ruleLater ? ', without a rule' : ''}`,
    );
    guard.release();
    onLeave(target.id);
  };

  const urlErrors = {
    admin: validateEndpointInput(adminUrl, 'Admin URL'),
    proxy: validateEndpointInput(proxyUrl, 'Public proxy URL', {
      allowClusterHttp: true,
    }),
  };
  const setupInput = useMemo<AdminSetupInput>(
    () => ({
      adminUrl,
      proxyUrl,
      idpPreset: presetId,
      mappingMode: rule.mode,
      customIssuerUrl: issuer.issuerUrl,
      customAudiences: issuer.audiences,
      proxyHeader: issuer.proxyHeader,
      fallbackSubjectClaim: issuer.fallbackSubjectClaim,
      account,
      issuerName: issuer.name,
      jwksUri: issuer.jwksUri,
      inlineJwks: issuer.inlineJwks,
      issuerEnabled: issuer.enabled,
      ...claimInput(rule),
      rule: ruleLater
        ? null
        : {
            name: rule.name.trim() || suggestedRuleName(rule, issuer.name),
            tokenTtlSecs: ttlSecs(rule),
            targetPrincipalId: rule.targetPrincipalId || undefined,
            jitTemplate:
              rule.mode === 'jit_human' ? templateOf(rule) : undefined,
            enabled: rule.enabled,
          },
    }),
    [adminUrl, proxyUrl, presetId, account, issuer, rule, ruleLater],
  );
  const ruleIsOff = !ruleLater && !rule.enabled;
  const startsLive = issuer.enabled && !ruleLater && !ruleIsOff;
  const turnOn = created ? null : (
    <ToggleSwitch
      label="Turn on now"
      description={
        !issuer.enabled
          ? 'It is added turned off, so you can review it first. Sign-ins are refused until you turn it on.'
          : ruleLater
            ? 'It is on, but nobody can sign in until it has a rule.'
            : ruleIsOff
              ? 'It is on, but nobody can sign in until you turn its rule on.'
              : 'Everyone who matches the rule can sign in right away.'
      }
      disabled={pending}
      checked={issuer.enabled}
      onChange={(event) =>
        setIssuer({ ...issuer, enabled: event.target.checked })
      }
    />
  );
  const addRuleNow = () => {
    setRuleLater(false);
    setStep('details');
  };
  const connectNext = (
    <p className="text-body text-text-muted">
      {startsLive ? 'Next, people' : 'Once sign-in works, people'} set up their
      tools with it.{' '}
      <Link
        to="/connect"
        search={{ auth: 'federation' } as never}
        className={SECTION_LINK_CLASS}
      >
        Set up a client in Connect
      </Link>
    </p>
  );
  const canGenerate = !urlErrors.admin && !urlErrors.proxy;

  const addresses = (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
      <Field
        label="Admin URL"
        hint="Where this console is reached."
        error={urlErrors.admin ?? undefined}
      >
        <Input
          type="url"
          className={cx(INPUT_CLASS, 'font-mono text-data')}
          placeholder="https://admin.example.com"
          value={adminUrl}
          onChange={(event) => setAdminUrl(event.target.value)}
        />
      </Field>
      <Field
        label="Public proxy URL"
        hint="Where clients send requests. It can differ from the admin URL."
        error={urlErrors.proxy ?? undefined}
      >
        <Input
          type="url"
          className={cx(INPUT_CLASS, 'font-mono text-data')}
          placeholder="https://proxy.example.com"
          value={proxyUrl}
          onChange={(event) => setProxyUrl(event.target.value)}
        />
      </Field>
    </div>
  );
  const canCopy = canGenerate && !mistyped && !accountError(presetId, account);
  const showPromptMistakes = () => {
    if (mistyped || !canGenerate) setOptionsOpen(true);
    showMistakes();
  };

  // These two never say in a token whether an email was verified.
  const emailChoice =
    !ruleLater &&
    (presetId === 'cloudflare_access' || presetId === 'entra_id') &&
    rule.conditions.some(
      ({ field }) => field === 'email' || field === 'email_domain',
    ) ? (
      <div className="flex flex-col gap-4">
        {rule.allowUnverifiedEmail ? null : (
          <Notice tone="warning" title="As it is, this rule refuses everyone">
            {presetId === 'cloudflare_access'
              ? 'It matches email, and Cloudflare Access does not say whether an email was verified. Match subjects instead, or accept unverified email.'
              : 'It matches email, and Entra ID does not say whether an email was verified. Match the tenant ID (claim tid) or groups instead.'}
          </Notice>
        )}
        <ToggleSwitch
          label="Accept unverified email"
          description={
            presetId === 'cloudflare_access'
              ? 'Safe only if every Access policy that lets people in requires an identity provider that proves the address.'
              : 'Microsoft advises against using email to decide who gets access.'
          }
          disabled={pending}
          checked={rule.allowUnverifiedEmail}
          onChange={(event) =>
            setRule({ ...rule, allowUnverifiedEmail: event.target.checked })
          }
        />
      </div>
    ) : null;
  const commands = (
    <div className="flex flex-col gap-8" data-agent-secret="">
      {emailChoice}
      {buildAdminManualSnippets(setupInput).map(
        ({ id, title, subtitle, code }) => {
          const words =
            (ruleLater ? RULE_LATER_WORDS[id] : undefined) ??
            (startsLive ? undefined : NOT_LIVE_WORDS[id]) ??
            SNIPPET_WORDS[id];
          return (
            <Section key={id} title={words?.title ?? title}>
              <p className="-mt-2 max-w-[65ch] text-body-sm text-text-muted">
                {words?.description ?? subtitle}
              </p>
              <CodeBlock
                label={words?.file ?? 'Shell'}
                copyLabel={`Copy: ${words?.title ?? title}`}
                code={code}
                maxLines={12}
              />
            </Section>
          );
        },
      )}
    </div>
  );
  const twinNotice = twin ? (
    <Notice
      tone="warning"
      title={`${twin.name} already uses this address`}
      action={
        <Button onClick={() => onLeave(twin.id)}>{`Open ${twin.name}`}</Button>
      }
    >
      Add a rule there instead of adding it twice.
    </Notice>
  ) : null;
  const ruleFields = (
    <div className="flex flex-col gap-8">
      <div className="surface-raise rounded-md px-4 py-3" aria-live="polite">
        <RulePreview draft={rule} data={data} />
      </div>
      <RuleFields
        draft={rule}
        onChange={(patch) => setRule({ ...rule, ...patch })}
        errors={strict ? allRuleErrors : typedRuleErrors}
        shown={ruleShown}
        issuerName={issuer.name.trim() || 'this provider'}
        principals={data.principalsQuery.data?.principals ?? null}
        disabled={pending}
        showEnabled
      />
    </div>
  );
  const ruleLaterButton = (
    <Button disabled={pending} onClick={() => setRuleLater(!ruleLater)}>
      {ruleLater ? 'Add a rule now' : 'Add the rule later'}
    </Button>
  );

  const matchedFields = new Set(rule.conditions.map(({ field }) => field));
  const commandsMatching = ruleLater
    ? undefined
    : guide?.matching && matchedFields.has('email_domain')
      ? 'The rule below matches the email domain.'
      : guide?.matching && matchedFields.has('email')
        ? 'The rule below matches one email address.'
        : guide?.matching;
  const agentBrowses = !(
    presetId === 'github_actions' ||
    (presetId === 'custom_oidc' && rule.mode === 'explicit_principal')
  );
  const providerName =
    presetId === 'custom_oidc' ? 'the provider' : guide?.name;
  const prompt = canCopy ? buildAdminSetupPrompt(setupInput) : null;
  const agentPath = () => (
    <div
      ref={detailsRef}
      {...tabPanelProps('add-provider', 'agent')}
      className={cx('flex max-w-[48rem] flex-col gap-10', PANEL_FOCUS_CLASS)}
    >
      <Section title="Identity provider" subtitle={existing}>
        <ProviderTiles value={presetId} onChange={(id) => pick(id)} />
      </Section>
      <AgentQuestions
        key={presetId}
        preset={presetId}
        account={account}
        onAccount={setAccount}
        issuer={issuer}
        onIssuer={(patch) => setIssuer({ ...issuer, ...patch })}
        issuerError={typedIssuerErrors.issuerUrl}
        rule={rule}
        onRule={(patch) => setRule({ ...rule, ...patch })}
        ruleErrors={typedRuleErrors}
        issuerShown={issuerShown}
        ruleShown={ruleShown}
        ruleLater={ruleLater}
        principals={data.principalsQuery.data?.principals ?? null}
      />
      {twin ? (
        <Notice
          title={`${twin.name} is already added`}
          action={
            <Button onClick={() => onLeave(twin.id)}>
              {`Open ${twin.name}`}
            </Button>
          }
        >
          The agent asks you before it changes anything there.
        </Notice>
      ) : null}
      <Section title="Prompt for your coding agent">
        <div className="flex flex-col gap-4">
          <p className="max-w-[65ch] text-body text-text-muted">
            {agentBrowses
              ? `It prepares ${providerName} in your browser, adds it`
              : `It checks who exactly signs in, adds ${providerName}`}
            {ruleLater ? '' : ' and its rule'} to cc-lb
            {startsLive ? ' and checks a real sign-in' : ''}.{' '}
            {agentBrowses
              ? 'Sign-in and two-factor steps stay with you, and it asks before each change.'
              : 'It asks before each change.'}
          </p>
          {prompt ? (
            <CopyButton
              text={prompt}
              label="Copy setup prompt"
              noun="Setup prompt"
              onCopied={() => setHandedOver(true)}
            />
          ) : (
            <Notice
              tone="warning"
              action={<Button onClick={showPromptMistakes}>Show</Button>}
            >
              Correct the marked value to get the prompt.
            </Notice>
          )}
          <p className="max-w-[65ch] text-body-sm text-text-muted">
            The agent needs {agentBrowses ? 'a browser tool and ' : ''}
            <code className="font-mono text-data">CC_LB_ADMIN_TOKEN</code>, the
            admin token your cc-lb server runs with. The prompt contains no
            secret.
          </p>
          {prompt ? (
            <div data-agent-secret="">
              <CodeBlock
                label="Setup prompt"
                copyLabel="Copy prompt text"
                code={prompt}
                wrap
                maxLines={14}
              />
            </div>
          ) : null}
        </div>
      </Section>
      <div className="flex flex-col gap-3 border-t border-subtle pt-5">
        <Disclosure
          title="More options"
          summary="names, addresses, keys, rule, on or off"
          open={optionsOpen}
          onOpenChange={setOptionsOpen}
        >
          <div className="flex max-w-[40rem] flex-col gap-10 pb-6">
            <Section title="cc-lb">
              <div className="flex flex-col gap-5">
                {addresses}
                {turnOn}
              </div>
            </Section>
            <Section
              title="Connection"
              subtitle="the agent fills in what is empty"
            >
              <IssuerFields
                draft={issuer}
                onChange={(patch) => setIssuer({ ...issuer, ...patch })}
                errors={typedIssuerErrors}
                shown={issuerShown}
                namePlaceholder={guide?.name}
                placeholders={{
                  issuerUrl:
                    accountIssuerUrl(presetId, account) ??
                    IDP_PRESETS[presetId].issuerUrlPlaceholder,
                  audiences: IDP_PRESETS[presetId].audienceExample,
                }}
                jwksHint={
                  jwksFromPreset
                    ? `Leave empty to use ${jwksFromPreset}`
                    : undefined
                }
                required={false}
              />
            </Section>
            <Section title="First rule" action={ruleLaterButton}>
              {ruleLater ? (
                <p className="text-body text-text-muted">
                  The provider is added without a rule. Nobody can sign in until
                  it has one.
                </p>
              ) : (
                ruleFields
              )}
            </Section>
          </div>
        </Disclosure>
        <Disclosure
          title="Commands instead of an agent"
          summary="curl and cc-lb.toml"
          open={commandsOpen}
          onOpenChange={setCommandsOpen}
        >
          <div className="flex flex-col gap-6 pb-6">
            <p className="max-w-[65ch] text-body text-text-muted">
              They cover cc-lb only, so prepare the provider yourself first.
              {guide ? ` ${guide.prepare}` : ''}
              {commandsMatching ? ` ${commandsMatching}` : ''} Then replace
              every value in
              {' <angle brackets>.'}
            </p>
            {canCopy ? commands : null}
          </div>
        </Disclosure>
      </div>
      {connectNext}
    </div>
  );

  return (
    <DocumentFrame
      title="Federation"
      width="reading"
      back={
        <Button
          variant="ghost"
          className="-ml-3 max-w-none self-start !whitespace-nowrap"
          iconLeft={<ChevronLeft strokeWidth={1.75} />}
          onClick={() => onLeave(created?.id)}
        >
          All identity providers
        </Button>
      }
    >
      <div className="flex flex-col gap-4">
        <h2 className="text-title-page text-text">Add identity provider</h2>
        <Tabs<AddPath>
          ariaLabel="How to add it"
          idPrefix="add-provider"
          value={path}
          onChange={switchPath}
          items={[
            { value: 'agent', label: 'Automated setup' },
            { value: 'manual', label: 'By hand' },
          ]}
        />
      </div>
      {path === 'agent' ? (
        agentPath()
      ) : (
        <div
          {...tabPanelProps('add-provider', 'manual')}
          className={cx('flex flex-col gap-8', PANEL_FOCUS_CLASS)}
        >
          <StepList
            ariaLabel="Steps to add an identity provider"
            steps={STEPS.map((item) =>
              item.id === 'provider' && guide
                ? { ...item, summary: guide.name }
                : item,
            )}
            current={step}
            onSelect={(id) => {
              const target = STEPS.find((item) => item.id === id);
              if (target && !pending) setStep(target.id);
            }}
          />
          <div
            ref={stepRef}
            tabIndex={-1}
            role="group"
            aria-label={STEPS.find(({ id }) => id === step)?.label}
            className="outline-none"
          >
            {step === 'provider' ? (
              <ProviderStep
                chosen={preset}
                existing={existing}
                onChoose={choose}
              />
            ) : step === 'details' ? (
              <div
                ref={detailsRef}
                className="flex max-w-[40rem] flex-col gap-10"
              >
                {guide ? (
                  <Section
                    title={`At ${guide.name === 'Another provider' ? 'your provider' : guide.name}`}
                  >
                    <p className="max-w-[65ch] text-body text-text-muted">
                      {[guide.prepare, guide.matching]
                        .filter(Boolean)
                        .join(' ')}
                    </p>
                  </Section>
                ) : null}
                <Section title="Connection">
                  <IssuerFields
                    draft={issuer}
                    onChange={(patch) => setIssuer({ ...issuer, ...patch })}
                    errors={strict ? allIssuerErrors : typedIssuerErrors}
                    shown={issuerShown}
                    disabled={created !== null}
                    namePlaceholder={guide?.name}
                    placeholders={{
                      issuerUrl: IDP_PRESETS[presetId].issuerUrlPlaceholder,
                      audiences: IDP_PRESETS[presetId].audienceExample,
                    }}
                    jwksHint={
                      jwksFromPreset
                        ? `Leave empty to use ${jwksFromPreset}`
                        : undefined
                    }
                    aside={
                      created ? (
                        <Notice>
                          {created.name} is already added. Only the rule is
                          left.
                        </Notice>
                      ) : (
                        twinNotice
                      )
                    }
                  />
                </Section>
                <Section
                  title="First rule"
                  subtitle={ruleLater ? undefined : 'you can add more later'}
                  action={ruleLaterButton}
                >
                  {ruleLater ? (
                    <p className="max-w-[65ch] text-body text-text-muted">
                      {created?.name ??
                        (issuer.name.trim() || 'The identity provider')}{' '}
                      is added without a rule. Nobody can sign in through it
                      until you add one on its page.
                    </p>
                  ) : (
                    ruleFields
                  )}
                </Section>
                <div className="flex flex-wrap gap-2 border-t border-subtle pt-5">
                  <Button variant="primary" onClick={toFinish}>
                    Continue
                  </Button>
                  <Button variant="ghost" onClick={() => setStep('provider')}>
                    Back
                  </Button>
                </div>
              </div>
            ) : (
              <div className="@container flex flex-col gap-6">
                <Tabs<Ending>
                  ariaLabel="How to finish"
                  idPrefix="add-provider-finish"
                  rule={false}
                  value={ending}
                  onChange={setEnding}
                  items={[
                    { value: 'here', label: 'Add it here' },
                    { value: 'commands', label: 'Run commands' },
                  ]}
                />
                <div
                  {...tabPanelProps('add-provider-finish', ending)}
                  className={cx('flex flex-col gap-6', PANEL_FOCUS_CLASS)}
                >
                  {ending === 'here' ? (
                    <>
                      <DetailRows>
                        <DetailRow label="Identity provider">
                          {issuer.name.trim() || (
                            <span className="text-text-faint">
                              Not filled in
                            </span>
                          )}
                        </DetailRow>
                        <DetailRow label="Issuer URL">
                          {issuer.issuerUrl.trim() ? (
                            <span className="font-mono text-data [overflow-wrap:anywhere]">
                              {issuer.issuerUrl.trim()}
                            </span>
                          ) : (
                            <span className="text-text-faint">
                              Not filled in
                            </span>
                          )}
                        </DetailRow>
                        <DetailRow label="Accepted audiences">
                          {audiences.length > 0 ? (
                            <span className="font-mono text-data [overflow-wrap:anywhere]">
                              {audiences.join(', ')}
                            </span>
                          ) : (
                            <span className="text-text-faint">
                              Not filled in
                            </span>
                          )}
                        </DetailRow>
                        <DetailRow
                          label="First rule"
                          action={
                            <Button
                              variant="ghost"
                              className="-my-1.5 max-w-none shrink-0 @lg:-mr-3 @max-lg:-ml-3"
                              disabled={pending}
                              onClick={() =>
                                ruleLater ? addRuleNow() : setRuleLater(true)
                              }
                            >
                              {ruleLater
                                ? 'Add a rule now'
                                : 'Add the rule later'}
                            </Button>
                          }
                        >
                          {ruleLater ? (
                            'Later. Nobody can sign in until it has one.'
                          ) : (
                            <>
                              <RulePreview draft={rule} data={data} />
                              {ruleIsOff ? (
                                <p className="mt-1 text-body-sm text-text-muted">
                                  Added turned off
                                </p>
                              ) : null}
                            </>
                          )}
                        </DetailRow>
                      </DetailRows>
                      {emailChoice}
                      {turnOn}
                      {error ? (
                        <Notice tone="danger" title="Not finished">
                          {error}
                        </Notice>
                      ) : null}
                      {!canCreate ? (
                        <Notice title="Your role cannot add identity providers">
                          Give the automated setup prompt or the commands to
                          someone who can.
                        </Notice>
                      ) : missing.length > 0 ? (
                        <Notice
                          title="A few details are missing"
                          action={
                            <Button onClick={backToDetails}>Fill in</Button>
                          }
                        >
                          Still needed: {missing.join(', ')}.
                        </Notice>
                      ) : null}
                      <div className="flex flex-wrap gap-2">
                        <Button
                          variant="primary"
                          loading={pending}
                          disabled={!canCreate || missing.length > 0}
                          onClick={() => void create()}
                        >
                          {!created
                            ? `Add ${issuer.name.trim() || 'identity provider'}`
                            : ruleLater
                              ? 'Finish without a rule'
                              : 'Try adding the rule again'}
                        </Button>
                        <Button
                          variant="ghost"
                          disabled={pending}
                          onClick={() => setStep('details')}
                        >
                          Back
                        </Button>
                      </div>
                      {connectNext}
                    </>
                  ) : (
                    <>
                      <p className="max-w-[65ch] text-body text-text-muted">
                        The same setup as commands for the admin API, or as
                        cc-lb.toml. They read the admin token from
                        CC_LB_ADMIN_TOKEN.
                      </p>
                      {addresses}
                      {turnOn}
                      {missing.length > 0 ? (
                        <Notice
                          action={
                            <Button onClick={backToDetails}>Fill in</Button>
                          }
                        >
                          {`Replace the values in <angle brackets> first: ${missing.join(', ')}.`}
                        </Notice>
                      ) : null}
                      {canGenerate ? commands : null}
                      <div className="flex flex-wrap items-center gap-2 border-t border-subtle pt-5">
                        <Button onClick={() => onLeave()}>
                          Done, show identity providers
                        </Button>
                        <Button
                          variant="ghost"
                          onClick={() => setStep('details')}
                        >
                          Back
                        </Button>
                      </div>
                      {connectNext}
                    </>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
      <DirtyGuardDialog guard={guard} subject="the new identity provider" />
    </DocumentFrame>
  );
}
