// "Add identity provider": by default a prompt for the operator's agent, or by
// hand in steps. Both work on the same details, so switching keeps them.
import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { Check, ChevronLeft, ChevronRight, Copy } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { FederationIssuer } from '../../../lib/api';
import { normalizeAuthorityUrl } from '../../../lib/federationRuleSummary';
import { resolveDefaultProxyOrigin } from '../../../lib/proxyOrigin';
import {
  useConnectOffer,
  useCreateFederationIssuer,
  useCreateFederationRule,
} from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { CodeBlock } from '../../kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { StepList } from '../../kit/StepList';
import { filledCaps } from '../../principals/LimitsEditor';
import { useZeroCapConfirm } from '../../principals/ZeroCapConfirm';
import { CopyLabel } from '../../ui/CopyLabel';
import { DetailRow, DetailRows } from '../../ui/DetailPane';
import { LoadFailureLine } from '../../ui/LoadFailure';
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
import { EmptyValue } from '../../ui/Table';
import { Tabs, tabPanelProps } from '../../ui/Tabs';
import { accountIssuerUrl, entraTenantId } from '../consoleSteps';
import {
  type AdminIdpPreset,
  type AdminSetupInput,
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  IDP_PRESETS,
  resolveEffectiveJwksUri,
  validateEndpointInput,
} from '../setupGenerators';
import {
  AgentQuestions,
  accountError,
  hasQuestions,
  ProviderTiles,
} from './AgentSetup';
import {
  type ConditionField,
  claimsOf,
  conditionIsBlank,
  createRuleBody,
  hasConditionValue,
  hasRuleErrors,
  ISSUER_FIELD_LABELS,
  type IssuerDraft,
  issuerBody,
  issuerErrors,
  mergeDraft,
  RULE_FIELD_LABELS,
  type RuleDraft,
  type RuleErrors,
  ruleErrors,
  sameValue,
  splitList,
  suggestedRuleName,
  templateOf,
  ttlSecs,
} from './drafts';
import { NEW_PRINCIPALS, RulePreview, useTaken } from './EditorDrawers';
import { errorText } from './errors';
import { IssuerFields } from './IssuerFields';
import {
  Disclosure,
  focusFirstError,
  focusMarkedField,
  useShownErrors,
} from './parts';
import { PRESET_GUIDES, type PresetGuide, presetDrafts } from './presets';
import { RuleFields } from './RuleFields';
import type { FederationData } from './useFederationData';

export type WizardStep = 'provider' | 'details' | 'finish';
type Ending = 'here' | 'commands';
export type AddPath = 'agent' | 'manual';
/** A tab of the page and, by hand, its step: the address has both. */
export interface WizardPlace {
  path: AddPath;
  step: WizardStep;
}
/** Its title takes focus when the page swaps to this view. */
export const ADD_PROVIDER_TITLE_ID = 'add-provider-title';

const STEPS: readonly { id: WizardStep; label: string }[] = [
  { id: 'provider', label: 'Provider' },
  { id: 'details', label: 'Details' },
  { id: 'finish', label: 'Finish' },
];
export const WIZARD_STEPS = STEPS.map(({ id }) => id);
const PANEL_FOCUS_CLASS =
  'rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-4';
/** The two tabs and the steps work on the same draft. */
const leavesWizard = (_: unknown, { tab }: Record<string, unknown>) =>
  tab !== 'setup' && tab !== 'manual';

const SNIPPET_WORDS: Record<
  string,
  { title: string; description?: string; file: string }
> = {
  'admin-api': {
    title: 'Add the provider and its rule',
    file: 'Setup script (curl and jq)',
  },
  'toml-seed': {
    title: 'Or declare them in cc-lb.toml',
    description: 'Later changes in this console win.',
    file: 'cc-lb.toml',
  },
  'verify-exchange': {
    title: 'Check that a sign-in works',
    file: 'Check (curl and jq)',
  },
  'rotate-key': {
    title: 'Rotate the signing key, only if you mean to',
    file: 'Rotation (curl and jq)',
  },
};

/** What the commands say when they leave the rule for later. */
const RULE_LATER_WORDS: typeof SNIPPET_WORDS = {
  'admin-api': {
    title: 'Add the provider',
    description: 'Adds no rule.',
    file: 'Setup script (curl and jq)',
  },
  'toml-seed': {
    title: 'Or declare it in cc-lb.toml',
    description: 'Later changes in this console win.',
    file: 'cc-lb.toml',
  },
};

/** The check, while the provider or its rule is off or missing. */
const NOT_LIVE_WORDS: typeof SNIPPET_WORDS = {
  'verify-exchange': {
    title: 'Check the signing keys',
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

const OPEN_PROXY_URL = 'https://<your-cc-lb-host>';

/** Typed settings that have no placeholder of their own in the prompt. */
const NAMED_WHEN_UNUSABLE = [
  'issuerUrl',
  'jwksUri',
  'inlineJwks',
  'proxyHeader',
  'fallbackSubjectClaim',
] as const;

/** Starting values of a provider. The prompt names it when nobody did. */
function draftsFor(id: AdminIdpPreset, path: AddPath) {
  const drafts = presetDrafts(id);
  return path === 'manual'
    ? drafts
    : { ...drafts, issuer: { ...drafts.issuer, name: '' } };
}

/**
 * The claims as the generators take them; what is blank or unusable stays
 * visibly open.
 */
function claimInput(
  rule: RuleDraft,
  errors: RuleErrors,
  preset: AdminIdpPreset,
  /** Known when the account was given as a tenant ID. */
  tenantId: string | null,
): Pick<AdminSetupInput, 'matchHint' | 'allowUnrestricted'> {
  if (rule.conditions.length === 0) return { allowUnrestricted: true };
  const claims = claimsOf({
    ...rule,
    allowFallbackSubject: rule.allowFallbackSubject && !errors.fallback,
    conditions: rule.conditions.map((row) =>
      hasConditionValue(row) && !errors.conditions[row.id]
        ? row
        : {
            ...row,
            claim: row.claim.trim() || '<claim>',
            values: [],
            value:
              (row.claim.trim() === 'tid' ? tenantId : null) ??
              OPEN_CLAIM_VALUES[row.claim.trim()] ??
              (preset === 'cloudflare_access' && row.field === 'sub_exact'
                ? '<cloudflare-access-sub>'
                : OPEN_VALUES[row.field]),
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
  notice,
  onChoose,
}: {
  chosen: AdminIdpPreset | null;
  notice: ReactNode;
  onChoose: (guide: PresetGuide) => void;
}) {
  return (
    <div className="flex flex-col gap-4">
      {notice}
      <ul aria-label="Identity providers" className="flex flex-col">
        {PRESET_GUIDES.map((guide) => (
          <li
            key={guide.id}
            className="border-b border-border-row last:border-b-0"
          >
            <button
              type="button"
              aria-pressed={chosen === guide.id}
              onClick={() => onChoose(guide)}
              className="flex min-h-14 w-full cursor-pointer items-center gap-4 rounded-sm py-2.5 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
            >
              <span className="min-w-0 flex-1">
                <span className="block text-body font-medium text-text">
                  {guide.name}
                </span>
                {guide.audience ? (
                  <span className="block text-body-sm text-text-muted">
                    {guide.audience}
                  </span>
                ) : null}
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
    </div>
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
      <CopyLabel copied={copied} label={label} />
    </Button>
  );
}

export function AddProvider({
  path,
  place,
  onGo,
  data,
  canCreate,
  onLeave,
}: {
  path: AddPath;
  place: WizardStep;
  onGo: (place: WizardPlace, options?: { replace: boolean }) => void;
  data: FederationData;
  canCreate: boolean;
  /** Back to the page, on the given provider if there is one. */
  onLeave: (issuerId?: string) => void;
}) {
  const createIssuer = useCreateFederationIssuer();
  const createRule = useCreateFederationRule();
  const offer = useConnectOffer();
  const pending = createIssuer.isPending || createRule.isPending;
  const zeroCaps = useZeroCapConfirm();

  const [preset, setPreset] = useState<AdminIdpPreset | null>(
    path === 'agent' ? 'google_workspace' : null,
  );
  const [account, setAccount] = useState('');
  const [optionsOpen, setOptionsOpen] = useState(false);
  const [commandsOpen, setCommandsOpen] = useState(false);
  // Reloading loses the draft, and the later steps are about its provider.
  const step = preset ? place : 'provider';
  const setStep = (next: WizardStep) => onGo({ path: 'manual', step: next });
  const lost = place !== step;
  // biome-ignore lint/correctness/useExhaustiveDependencies: once, when the draft turns out to be gone.
  useEffect(() => {
    if (lost) onGo({ path: 'manual', step: 'provider' }, { replace: true });
  }, [lost]);
  const [ending, setEnding] = useState<Ending>(canCreate ? 'here' : 'commands');
  const [start, setStart] = useState(() =>
    draftsFor(preset ?? 'custom_oidc', path),
  );
  const [issuer, setIssuer] = useState<IssuerDraft>(start.issuer);
  const [rule, setRule] = useState<RuleDraft>(start.rule);
  const [ruleLater, setRuleLater] = useState(false);
  const [created, setCreated] = useState<FederationIssuer | null>(null);
  /** Blank required fields count as errors once the user came back to fill them. */
  const [strict, setStrict] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** What the copied prompt was made of; later edits are unsaved again. */
  const [handedOver, setHandedOver] = useState<unknown>(null);
  const [adminUrl, setAdminUrl] = useState(() => window.location.origin);
  const [typedProxyUrl, setProxyUrl] = useState<string | null>(null);
  const defaultProxyUrl = resolveDefaultProxyOrigin(
    offer.data?.public_proxy_url,
  );
  const proxyUrl = typedProxyUrl ?? defaultProxyUrl;

  const issuerShown = useShownErrors();
  const ruleShown = useShownErrors();
  const detailsRef = useRef<HTMLDivElement>(null);
  const stepRef = useRef<HTMLDivElement>(null);
  const firstRender = useRef(true);
  const showErrors = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: focus follows the step.
  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    if (showErrors.current) {
      showErrors.current = false;
      focusMarkedField(detailsRef.current);
      return;
    }
    stepRef.current?.focus({ preventScroll: true });
    window.scrollTo({ top: 0 });
  }, [step]);

  const work = [issuer, rule, ruleLater, account.trim()];
  const guard = useDirtyGuard({
    dirty:
      !(handedOver && sameValue(work, handedOver)) &&
      !(
        sameValue(issuer, start.issuer) &&
        sameValue(rule, start.rule) &&
        !ruleLater &&
        !account.trim()
      ),
    leaves: leavesWizard,
  });
  const leaveTo = (issuerId?: string) =>
    guard.guardClose(() => onLeave(issuerId));

  const guide = PRESET_GUIDES.find(({ id }) => id === preset);
  const issuers = data.issuersQuery.data?.issuers;
  const loadNotice = data.issuersQuery.isError ? (
    <Notice tone="warning">
      Could not load the identity providers you already have.
    </Notice>
  ) : null;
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
    const next = draftsFor(id, by);
    const merged = {
      ...mergeDraft(start.rule, rule, next.rule).draft,
      // Accepted for one provider, never for the next one.
      allowUnverifiedEmail: next.rule.allowUnverifiedEmail,
    };
    const [asked] = start.rule.conditions;
    const [asks] = next.rule.conditions;
    const otherQuestion =
      asked?.field !== asks?.field || asked?.claim !== asks?.claim;
    setIssuer(mergeDraft(start.issuer, issuer, next.issuer).draft);
    setRule(
      otherQuestion || rule.mode !== next.rule.mode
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
  const convertTo = (next: AddPath) => {
    if (!preset) {
      if (next === 'agent') pick('google_workspace', next);
      return;
    }
    const { name } = draftsFor(preset, next).issuer;
    const untouched = issuer.name === start.issuer.name;
    // By hand there is no question about the account, only the issuer URL and
    // the tenant in the rule.
    const byHand = next === 'manual';
    const issuerUrl =
      byHand && !issuer.issuerUrl.trim()
        ? accountIssuerUrl(preset, account)
        : null;
    const tenantId = byHand ? entraTenantId(account) : null;
    setIssuer({
      ...issuer,
      ...(untouched ? { name } : {}),
      ...(issuerUrl ? { issuerUrl } : {}),
    });
    if (tenantId) {
      setRule({
        ...rule,
        conditions: rule.conditions.map((row) =>
          row.claim.trim() === 'tid' && !row.value.trim()
            ? { ...row, value: tenantId }
            : row,
        ),
      });
    }
    setStart({ ...start, issuer: { ...start.issuer, name } });
  };
  // The address decides the tab, also after Back.
  const [shownPath, setShownPath] = useState(path);
  if (shownPath !== path) {
    setShownPath(path);
    convertTo(path);
  }

  const audiences = splitList(issuer.audiences);
  const taken = useTaken(issuer);
  const typedIssuerErrors = {
    ...issuerErrors(issuer, { allowBlank: true }),
    ...taken.errors,
  };
  const typedRuleErrors = ruleErrors(rule, {
    audiences,
    allowBlank: true,
    github: preset === 'github_actions',
  });
  const allIssuerErrors = { ...issuerErrors(issuer), ...taken.errors };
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
    showErrors.current = true;
  };

  const presetId = preset ?? 'custom_oidc';
  const jwksFromPreset = issuer.issuerUrl.trim()
    ? resolveEffectiveJwksUri(IDP_PRESETS[presetId], issuer.issuerUrl)
    : null;

  // The pending state arrives a render late; a double click is faster.
  const creating = useRef(false);
  const add = async () => {
    if (creating.current) return;
    creating.current = true;
    try {
      await create();
    } finally {
      creating.current = false;
    }
  };
  const create = async () => {
    if (
      !ruleLater &&
      rule.mode === 'jit_human' &&
      !(await zeroCaps.confirm(NEW_PRINCIPALS, filledCaps(rule.limits)))
    ) {
      return;
    }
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
      if (taken.note(cause)) {
        backToDetails();
        return;
      }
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
      `${target.name} added${target.enabled ? '' : ', turned off'}${ruleLater ? ', without a rule' : ''}`,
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
  // Unusable values never reach a prompt or a command. Above all, an admin URL
  // on plain http would send the admin token in clear text.
  const setupInput = (): AdminSetupInput => {
    const usable = (key: (typeof NAMED_WHEN_UNUSABLE)[number]) =>
      typedIssuerErrors[key] ? '' : issuer[key];
    const usableAccount = accountError(presetId, account) ? '' : account;
    return {
      adminUrl: urlErrors.admin ? '' : adminUrl,
      proxyUrl: urlErrors.proxy ? OPEN_PROXY_URL : proxyUrl,
      idpPreset: presetId,
      mappingMode: rule.mode,
      customIssuerUrl:
        usable('issuerUrl').trim() ||
        (accountIssuerUrl(presetId, usableAccount) ?? ''),
      customAudiences: issuer.audiences,
      proxyHeader: usable('proxyHeader'),
      fallbackSubjectClaim: usable('fallbackSubjectClaim'),
      account: usableAccount,
      issuerName: issuer.name,
      jwksUri: usable('jwksUri'),
      inlineJwks: usable('inlineJwks'),
      issuerEnabled: issuer.enabled,
      ...claimInput(
        rule,
        typedRuleErrors,
        presetId,
        entraTenantId(usableAccount),
      ),
      rule: ruleLater
        ? null
        : {
            name:
              rule.name.trim() ||
              (path === 'manual'
                ? suggestedRuleName(rule, issuer.name)
                : undefined),
            tokenTtlSecs: typedRuleErrors.ttl ? undefined : ttlSecs(rule),
            targetPrincipalId: rule.targetPrincipalId || undefined,
            jitTemplate:
              rule.mode === 'jit_human' ? templateOf(rule) : undefined,
            enabled: rule.enabled,
          },
      unusable: [
        ...NAMED_WHEN_UNUSABLE.filter(
          (key) =>
            typedIssuerErrors[key] &&
            // The prompt already asks for this one by its example.
            !(presetId === 'custom_oidc' && key === 'issuerUrl'),
        ).map((key) => ISSUER_FIELD_LABELS[key]),
        ...(!ruleLater && typedRuleErrors.ttl ? [RULE_FIELD_LABELS.ttl] : []),
        ...(!ruleLater && typedRuleErrors.limits
          ? [RULE_FIELD_LABELS.limits]
          : []),
        ...(!ruleLater && typedRuleErrors.fallback
          ? [RULE_FIELD_LABELS.allowFallbackSubject]
          : []),
      ],
    };
  };
  const ruleIsOff = !ruleLater && !rule.enabled;
  const startsLive = issuer.enabled && !ruleLater && !ruleIsOff;
  const turnOn = created ? null : (
    <ToggleSwitch
      label="Turn on now"
      description={
        !issuer.enabled
          ? 'Sign-ins are refused until you turn it on.'
          : ruleLater
            ? 'Nobody can sign in until it has a rule.'
            : ruleIsOff
              ? 'Nobody can sign in until its rule is on.'
              : undefined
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
    <Link
      to="/connect"
      search={{ auth: 'federation' }}
      className={cx(SECTION_LINK_CLASS, 'self-start')}
    >
      Set up a tool in Connect
    </Link>
  );
  const adminField = (
    <Field label="Admin URL" error={urlErrors.admin ?? undefined}>
      <Input
        type="url"
        className={cx(INPUT_CLASS, 'font-mono text-data')}
        placeholder="https://admin.example.com"
        value={adminUrl}
        onChange={(event) => setAdminUrl(event.target.value)}
      />
    </Field>
  );
  const proxyField = (
    <div className="flex min-w-0 flex-col gap-2">
      <Field label="Public proxy URL" error={urlErrors.proxy ?? undefined}>
        <Input
          type="url"
          className={cx(INPUT_CLASS, 'font-mono text-data')}
          placeholder="https://proxy.example.com"
          value={proxyUrl}
          onChange={(event) => setProxyUrl(event.target.value)}
        />
      </Field>
      {offer.isFetched && !offer.data ? (
        <LoadFailureLine
          what="the proxy address"
          retrying={offer.isFetching}
          onRetry={() => void offer.refetch()}
        />
      ) : null}
    </div>
  );
  const addressGrid = (fields: ReactNode) => (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">{fields}</div>
  );
  // An address the page could not work out is asked for in view. That depends
  // on the starting value only, so a field does not move while it is edited.
  const askAdmin = validateEndpointInput(window.location.origin, '') !== null;
  const askProxy =
    offer.isFetched &&
    validateEndpointInput(defaultProxyUrl, '', { allowClusterHttp: true }) !==
      null;
  /** The first problem inside "More options", shown on its closed line. */
  const optionsError = [
    askAdmin ? null : urlErrors.admin,
    askProxy ? null : urlErrors.proxy,
    ...NAMED_WHEN_UNUSABLE.map((key) =>
      presetId === 'custom_oidc' && key === 'issuerUrl'
        ? null
        : typedIssuerErrors[key],
    ),
    ...(ruleLater
      ? []
      : [
          typedRuleErrors.ttl,
          typedRuleErrors.limits,
          typedRuleErrors.fallback,
          // The preset's own condition is a question of step 2.
          ...(rule.conditions.length > 1 ||
          rule.conditions[0]?.field !== start.rule.conditions[0]?.field
            ? Object.values(typedRuleErrors.conditions)
            : []),
        ]),
  ].find(Boolean);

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
      {buildAdminManualSnippets(setupInput()).map(({ id, title, code }) => {
        const words =
          (ruleLater ? RULE_LATER_WORDS[id] : undefined) ??
          (startsLive ? undefined : NOT_LIVE_WORDS[id]) ??
          SNIPPET_WORDS[id];
        return (
          <Section key={id} title={words?.title ?? title}>
            {words?.description ? (
              <p className="-mt-2 max-w-[65ch] text-body-sm text-text-muted">
                {words.description}
              </p>
            ) : null}
            <CodeBlock
              label={words?.file ?? 'Shell'}
              copyLabel={`Copy: ${words?.title ?? title}`}
              code={code}
              maxLines={12}
            />
          </Section>
        );
      })}
    </div>
  );
  const twinNotice = twin ? (
    <Notice
      tone="warning"
      title={`${twin.name} already uses this address`}
      action={
        <Button onClick={() => leaveTo(twin.id)}>{`Open ${twin.name}`}</Button>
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
        blankName={
          path === 'manual'
            ? undefined
            : rule.mode === 'jit_human'
              ? 'default-human-jit'
              : 'default-explicit'
        }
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

  const commandsMatching =
    ruleLater ||
    rule.conditions.some(
      ({ field }) => field === 'email' || field === 'email_domain',
    )
      ? undefined
      : guide?.matching;
  const agentBrowses = !(
    presetId === 'github_actions' ||
    (presetId === 'custom_oidc' && rule.mode === 'explicit_principal')
  );
  const asks = askAdmin || askProxy || hasQuestions(presetId, ruleLater);
  const agentPath = (prompt: string) => (
    <div
      ref={detailsRef}
      {...tabPanelProps('add-provider', 'agent')}
      className={cx('flex flex-col gap-10', PANEL_FOCUS_CLASS)}
    >
      <Section title="1. Pick your identity provider">
        {loadNotice}
        <ProviderTiles value={presetId} onChange={(id) => pick(id)} />
      </Section>
      {asks ? (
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
          ruleLater={ruleLater}
          principals={data.principalsQuery.data?.principals ?? null}
          addresses={
            askAdmin || askProxy ? (
              <>
                {askAdmin ? adminField : null}
                {askProxy ? proxyField : null}
              </>
            ) : null
          }
        />
      ) : null}
      {twin ? (
        <Notice
          title={`${twin.name} is already added`}
          action={
            <Button onClick={() => leaveTo(twin.id)}>
              {`Open ${twin.name}`}
            </Button>
          }
        ></Notice>
      ) : null}
      <Section
        title={`${asks ? 3 : 2}. Copy the prompt and paste it into your coding agent`}
      >
        <div className="flex flex-col gap-4">
          <CopyButton
            text={prompt}
            label="Copy setup prompt"
            noun="Setup prompt"
            onCopied={() => setHandedOver(work)}
          />
          <p className="max-w-[65ch] text-body-sm text-text-muted">
            Needs {agentBrowses ? 'a browser tool and ' : ''}
            <code className="font-mono text-data">CC_LB_ADMIN_TOKEN</code>, your
            server’s admin token.
          </p>
          <div data-agent-secret="">
            <CodeBlock
              label="Setup prompt"
              copyLabel="Copy prompt text"
              code={prompt}
              wrap
              // 14 whole lines under the top padding.
              maxLines={14.4}
              // The heading and the button above already name and copy it.
              className="[&>figcaption]:hidden [&>section]:pt-4"
            />
          </div>
        </div>
      </Section>
      <div className="flex flex-col gap-3 border-t border-subtle pt-5">
        <Disclosure
          title="More options"
          summary={
            optionsError ? (
              <span className="text-danger-text">{optionsError}</span>
            ) : undefined
          }
          open={optionsOpen}
          onOpenChange={setOptionsOpen}
        >
          <div className="flex max-w-form flex-col gap-10 pb-6">
            <Section title="cc-lb">
              <div className="flex flex-col gap-5">
                {askAdmin && askProxy
                  ? null
                  : addressGrid(
                      <>
                        {askAdmin ? null : adminField}
                        {askProxy ? null : proxyField}
                      </>,
                    )}
                {turnOn}
              </div>
            </Section>
            <Section title="Connection (optional)">
              <IssuerFields
                draft={issuer}
                onChange={(patch) => setIssuer({ ...issuer, ...patch })}
                errors={typedIssuerErrors}
                shown={issuerShown}
                namePlaceholder={`${presetId}-default`}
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
                  Nobody can sign in until it has a rule.
                </p>
              ) : (
                ruleFields
              )}
            </Section>
          </div>
        </Disclosure>
        <Disclosure
          title="Commands instead of an agent"
          open={commandsOpen}
          onOpenChange={setCommandsOpen}
        >
          <div className="flex flex-col gap-6 pb-6">
            <p className="max-w-[65ch] text-body text-text-muted">
              Covers cc-lb only, so prepare the provider first.
              {guide ? ` ${guide.prepare}` : ''}
              {commandsMatching ? ` ${commandsMatching}` : ''} Replace every
              {' <angle bracket>.'}
            </p>
            {commands}
          </div>
        </Disclosure>
      </div>
      {/* Nothing to connect to before the agent has set it up. */}
      {handedOver ? connectNext : null}
    </div>
  );

  return (
    <DocumentFrame
      title="Federation"
      width="narrow"
      back={
        <Button
          variant="ghost"
          className="-ml-3 max-w-none self-start !whitespace-nowrap"
          iconLeft={<ChevronLeft strokeWidth={1.75} />}
          onClick={() => leaveTo(created?.id)}
        >
          All identity providers
        </Button>
      }
    >
      <div className="flex flex-col gap-4">
        <h2
          id={ADD_PROVIDER_TITLE_ID}
          tabIndex={-1}
          className="self-start rounded-xs text-title-page text-text outline-none focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          Add identity provider
        </h2>
        <Tabs<AddPath>
          ariaLabel="How to add it"
          idPrefix="add-provider"
          value={path}
          onChange={(next) => onGo({ path: next, step: 'provider' })}
          items={[
            { value: 'agent', label: 'Automated setup' },
            { value: 'manual', label: 'By hand' },
          ]}
        />
      </div>
      {path === 'agent' ? (
        agentPath(buildAdminSetupPrompt(setupInput()))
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
                : item.id === 'details'
                  ? { ...item, incomplete: mistyped || missing.length > 0 }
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
                notice={loadNotice}
                onChoose={choose}
              />
            ) : step === 'details' ? (
              <div ref={detailsRef} className="flex max-w-form flex-col gap-10">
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
                        <Notice>Already added. Only the rule is left.</Notice>
                      ) : (
                        twinNotice
                      )
                    }
                  />
                </Section>
                <Section title="First rule" action={ruleLaterButton}>
                  {ruleLater ? (
                    <p className="max-w-[65ch] text-body text-text-muted">
                      Nobody can sign in until you add a rule.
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
                            <EmptyValue label="Not filled in" />
                          )}
                        </DetailRow>
                        <DetailRow label="Issuer URL">
                          {issuer.issuerUrl.trim() ? (
                            <span className="font-mono text-data [overflow-wrap:anywhere]">
                              {issuer.issuerUrl.trim()}
                            </span>
                          ) : (
                            <EmptyValue label="Not filled in" />
                          )}
                        </DetailRow>
                        <DetailRow label="Accepted audiences">
                          {audiences.length > 0 ? (
                            <span className="font-mono text-data [overflow-wrap:anywhere]">
                              {audiences.join(', ')}
                            </span>
                          ) : (
                            <EmptyValue label="Not filled in" />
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
                            'Later'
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
                          onClick={() => void add()}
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
                    </>
                  ) : (
                    <>
                      <p className="max-w-[65ch] text-body text-text-muted">
                        Reads the admin token from CC_LB_ADMIN_TOKEN.
                      </p>
                      {addressGrid(
                        <>
                          {adminField}
                          {proxyField}
                        </>,
                      )}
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
                      {commands}
                      <div className="flex flex-wrap items-center gap-2 border-t border-subtle pt-5">
                        <Button
                          onClick={() => {
                            guard.release();
                            onLeave();
                          }}
                        >
                          Done, show identity providers
                        </Button>
                        <Button
                          variant="ghost"
                          onClick={() => setStep('details')}
                        >
                          Back
                        </Button>
                      </div>
                    </>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
      {created ? (
        <DirtyGuardDialog
          guard={guard}
          title="Leave without a rule?"
          confirmLabel="Leave without a rule"
        />
      ) : (
        <DirtyGuardDialog guard={guard} subject="the new identity provider" />
      )}
      {zeroCaps.dialog}
    </DocumentFrame>
  );
}
