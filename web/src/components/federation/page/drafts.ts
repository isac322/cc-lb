// What the identity provider form and the rule form edit, and how a draft
// becomes a request. Nothing here renders.
import type {
  CreateFederationIssuerInput,
  CreateFederationRuleInput,
  FederationIssuer,
  FederationJitNameSource,
  FederationJitTemplate,
  FederationMappingMode,
  FederationMatchClaims,
  FederationRule,
  UpdateFederationRuleInput,
} from '../../../lib/api';
import {
  type CapDraft,
  capsReady,
  filledCaps,
} from '../../principals/LimitsEditor';
import {
  isLoopbackHostname,
  normalizeAndValidateFallbackSubjectClaim,
  normalizeAndValidateProxyHeader,
} from '../setupGenerators';

export type Errors<K extends string = string> = Partial<Record<K, string>>;

export function splitList(raw: string): string[] {
  return raw
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter(Boolean);
}

/** Same content, ignoring the row ids that only React needs. */
export function sameValue(a: unknown, b: unknown): boolean {
  const text = (value: unknown) =>
    JSON.stringify(value, (key, item) => (key === 'id' ? undefined : item));
  return text(a) === text(b);
}

/**
 * Puts the user's edits on top of a newer version. `conflicts` are the fields
 * both sides changed to different values; the user's value is kept.
 */
export function mergeDraft<T extends object>(
  base: T,
  mine: T,
  latest: T,
): { draft: T; conflicts: (keyof T)[] } {
  const draft = { ...latest };
  const conflicts: (keyof T)[] = [];
  for (const key of Object.keys(latest) as (keyof T)[]) {
    if (sameValue(mine[key], base[key])) continue;
    draft[key] = mine[key];
    if (
      !sameValue(latest[key], base[key]) &&
      !sameValue(latest[key], mine[key])
    ) {
      conflicts.push(key);
    }
  }
  return { draft, conflicts };
}

// ─── Identity provider ───────────────────────────────────────────────────────

export interface IssuerDraft {
  name: string;
  issuerUrl: string;
  audiences: string;
  jwksUri: string;
  inlineJwks: string;
  proxyHeader: string;
  fallbackSubjectClaim: string;
  enabled: boolean;
}

export const ISSUER_FIELD_LABELS: Record<keyof IssuerDraft, string> = {
  name: 'Name',
  issuerUrl: 'Issuer URL',
  audiences: 'Accepted audiences',
  jwksUri: 'Key address',
  inlineJwks: 'Fixed keys',
  proxyHeader: 'Proxy header',
  fallbackSubjectClaim: 'Fallback subject claim',
  enabled: 'On or off',
};

export const EMPTY_ISSUER: IssuerDraft = {
  name: '',
  issuerUrl: '',
  audiences: '',
  jwksUri: '',
  inlineJwks: '',
  proxyHeader: '',
  fallbackSubjectClaim: '',
  enabled: true,
};

export function issuerDraft(issuer: FederationIssuer): IssuerDraft {
  return {
    name: issuer.name,
    issuerUrl: issuer.issuer_url,
    audiences: issuer.audiences.join(', '),
    jwksUri: issuer.jwks_uri ?? '',
    inlineJwks: issuer.inline_jwks ?? '',
    proxyHeader: issuer.proxy_header ?? '',
    fallbackSubjectClaim: issuer.fallback_subject_claim ?? '',
    enabled: issuer.enabled,
  };
}

function urlError(raw: string): string | undefined {
  let url: URL;
  try {
    // The browser would encode a space; the server refuses it.
    if (/\s/.test(raw.trim())) throw new Error('space');
    url = new URL(raw.trim());
  } catch {
    return 'Enter a full address, such as https://idp.example.com';
  }
  if (url.protocol === 'https:') return undefined;
  if (url.protocol === 'http:' && isLoopbackHostname(url.hostname)) {
    return undefined;
  }
  return 'The address must start with https://';
}

function jwksError(raw: string): string | undefined {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (
      parsed &&
      typeof parsed === 'object' &&
      'keys' in parsed &&
      Array.isArray(parsed.keys)
    ) {
      return undefined;
    }
  } catch {
    return 'This is not valid JSON';
  }
  return 'Enter a JSON object with a "keys" list';
}

/** Problems with what was typed; blank required fields are `issuerMissing`. */
function issuerTypedErrors(draft: IssuerDraft): Errors<keyof IssuerDraft> {
  return {
    issuerUrl: draft.issuerUrl.trim() ? urlError(draft.issuerUrl) : undefined,
    jwksUri: draft.jwksUri.trim() ? urlError(draft.jwksUri) : undefined,
    inlineJwks: draft.inlineJwks.trim()
      ? jwksError(draft.inlineJwks)
      : undefined,
    proxyHeader:
      normalizeAndValidateProxyHeader(draft.proxyHeader).error ?? undefined,
    fallbackSubjectClaim:
      normalizeAndValidateFallbackSubjectClaim(draft.fallbackSubjectClaim)
        .error ?? undefined,
  };
}

export function issuerErrors(
  draft: IssuerDraft,
  { allowBlank = false }: { allowBlank?: boolean } = {},
): Errors<keyof IssuerDraft> {
  const errors = issuerTypedErrors(draft);
  if (allowBlank) return errors;
  if (!draft.name.trim()) errors.name = 'Enter a name';
  if (!draft.issuerUrl.trim()) errors.issuerUrl = 'Enter the issuer URL';
  if (splitList(draft.audiences).length === 0) {
    errors.audiences = 'Enter at least one audience';
  }
  return errors;
}

export function issuerBody(draft: IssuerDraft): CreateFederationIssuerInput {
  return {
    name: draft.name.trim(),
    issuer_url: draft.issuerUrl.trim(),
    audiences: splitList(draft.audiences),
    jwks_uri: draft.jwksUri.trim() || null,
    proxy_header: draft.proxyHeader.trim() || null,
    fallback_subject_claim: draft.fallbackSubjectClaim.trim() || null,
    inline_jwks: draft.inlineJwks.trim() || null,
    enabled: draft.enabled,
  };
}

// ─── Rule ────────────────────────────────────────────────────────────────────

export type ConditionField =
  | 'email_domain'
  | 'email'
  | 'groups_any'
  | 'sub_exact'
  | 'sub_prefix'
  | 'audiences_any'
  | 'exact_claim';

export interface Condition {
  id: number;
  field: ConditionField;
  /** The value, or the entry being typed for a list. */
  value: string;
  /** Claim name, only for `exact_claim`. */
  claim: string;
  /** Entries already added, only for lists. */
  values: string[];
}

export type TtlUnit = 'sec' | 'min' | 'hour';
const TTL_UNIT_SECS: Record<TtlUnit, number> = { sec: 1, min: 60, hour: 3600 };
export const MAX_TTL_SECS = 3600;

export interface RuleDraft {
  name: string;
  conditions: Condition[];
  allowUnverifiedEmail: boolean;
  allowFallbackSubject: boolean;
  mode: FederationMappingMode;
  targetPrincipalId: string;
  nameSource: FederationJitNameSource;
  namePrefix: string;
  ttl: string;
  ttlUnit: TtlUnit;
  models: string;
  upstreams: string[];
  limits: CapDraft[];
  enabled: boolean;
}

export const RULE_FIELD_LABELS: Record<keyof RuleDraft, string> = {
  name: 'Name',
  conditions: 'Conditions',
  allowUnverifiedEmail: 'Accept unverified email',
  allowFallbackSubject: 'Accept the fallback subject',
  mode: 'Own or shared principal',
  targetPrincipalId: 'Shared principal',
  nameSource: 'Principal name',
  namePrefix: 'Name prefix',
  ttl: 'Token lifetime',
  ttlUnit: 'Token lifetime unit',
  models: 'Allowed models',
  upstreams: 'Allowed upstreams',
  limits: 'Caps',
  enabled: 'On or off',
};

let nextConditionId = 1;

export function newCondition(
  field: ConditionField,
  fill: Partial<Pick<Condition, 'value' | 'claim' | 'values'>> = {},
): Condition {
  nextConditionId += 1;
  return {
    id: nextConditionId,
    field,
    value: '',
    claim: '',
    values: [],
    ...fill,
  };
}

export function isListField(field: ConditionField): boolean {
  return field === 'groups_any' || field === 'audiences_any';
}

/** Every entry of a list, including one still being typed. */
export function listEntries({ values, value }: Condition): string[] {
  const typed = value.trim();
  return typed && !values.includes(typed) ? [...values, typed] : values;
}

/** False for a claim that is named but has no value yet. */
export function hasConditionValue(condition: Condition): boolean {
  return isListField(condition.field)
    ? listEntries(condition).length > 0
    : Boolean(condition.value.trim());
}

/** `owner/repo`, also from the address of a repository page or clone. */
export function githubRepository(raw: string): string {
  const value = raw.trim();
  const path = value.replace(
    /^(?:https?:\/\/|ssh:\/\/|git@)?(?:[\w-]+@)?(?:www\.)?github\.com[/:]/i,
    '',
  );
  if (path === value) return value;
  const [owner = '', repo = ''] = path.replace(/[?#].*$/, '').split('/');
  return repo ? `${owner}/${repo.replace(/\.git$/, '')}` : owner;
}

export function conditionIsBlank(condition: Condition): boolean {
  return isListField(condition.field)
    ? listEntries(condition).length === 0
    : !condition.value.trim() &&
        (condition.field !== 'exact_claim' || !condition.claim.trim());
}

function splitTtl(secs: number): Pick<RuleDraft, 'ttl' | 'ttlUnit'> {
  if (secs % 3600 === 0) return { ttl: String(secs / 3600), ttlUnit: 'hour' };
  if (secs % 60 === 0) return { ttl: String(secs / 60), ttlUnit: 'min' };
  return { ttl: String(secs), ttlUnit: 'sec' };
}

export function ttlSecs(draft: Pick<RuleDraft, 'ttl' | 'ttlUnit'>): number {
  return Number(draft.ttl.trim() || Number.NaN) * TTL_UNIT_SECS[draft.ttlUnit];
}

export function newRuleDraft(first: Condition): RuleDraft {
  return {
    name: '',
    conditions: [first],
    allowUnverifiedEmail: false,
    allowFallbackSubject: false,
    mode: 'jit_human',
    targetPrincipalId: '',
    nameSource: 'email',
    namePrefix: '',
    ...splitTtl(900),
    models: '',
    upstreams: [],
    limits: [],
    enabled: true,
  };
}

function conditionsOf(claims: FederationMatchClaims): Condition[] {
  const rows: Condition[] = [];
  if (claims.email_domain) {
    rows.push(newCondition('email_domain', { value: claims.email_domain }));
  }
  if (claims.email) rows.push(newCondition('email', { value: claims.email }));
  if (claims.groups_any?.length) {
    rows.push(newCondition('groups_any', { values: claims.groups_any }));
  }
  if (claims.sub_exact) {
    rows.push(newCondition('sub_exact', { value: claims.sub_exact }));
  }
  if (claims.sub_prefix) {
    rows.push(newCondition('sub_prefix', { value: claims.sub_prefix }));
  }
  if (claims.audiences_any?.length) {
    rows.push(newCondition('audiences_any', { values: claims.audiences_any }));
  }
  for (const [claim, value] of Object.entries(claims.exact_claims ?? {})) {
    rows.push(newCondition('exact_claim', { claim, value }));
  }
  return rows;
}

export function ruleDraft(rule: FederationRule): RuleDraft {
  const template = rule.jit_template;
  return {
    name: rule.name,
    conditions: conditionsOf(rule.match_claims),
    allowUnverifiedEmail: Boolean(rule.match_claims.allow_unverified_email),
    allowFallbackSubject: Boolean(rule.match_claims.allow_fallback_subject),
    mode: rule.mapping_mode,
    targetPrincipalId: rule.target_principal_id ?? '',
    nameSource: template?.name_source ?? 'email',
    namePrefix: template?.name_prefix ?? '',
    ...splitTtl(rule.token_ttl_secs),
    models: (template?.allowed_models ?? []).join(', '),
    upstreams: template?.allowed_upstreams ?? [],
    limits: template?.default_limits ?? [],
    enabled: rule.enabled,
  };
}

/** `gap` stands in for blanks, so a preview can show where they are. */
export function claimsOf(draft: RuleDraft, gap = ''): FederationMatchClaims {
  const claims: FederationMatchClaims = {
    sub_exact: null,
    sub_prefix: null,
    email: null,
    email_domain: null,
    groups_any: [],
    audiences_any: [],
    exact_claims: {},
    allow_unverified_email: draft.allowUnverifiedEmail,
    allow_fallback_subject:
      draft.mode === 'explicit_principal' && draft.allowFallbackSubject,
  };
  for (const row of draft.conditions) {
    const typed = row.value.trim() || gap;
    const value =
      row.field === 'exact_claim' && row.claim.trim() === 'repository'
        ? githubRepository(typed)
        : typed;
    switch (row.field) {
      case 'groups_any':
      case 'audiences_any': {
        const entries = listEntries(row);
        claims[row.field] = entries.length > 0 ? entries : gap ? [gap] : [];
        break;
      }
      case 'exact_claim': {
        const claim = row.claim.trim() || gap;
        if (claim && value) {
          claims.exact_claims = { ...claims.exact_claims, [claim]: value };
        }
        break;
      }
      case 'email_domain':
        claims.email_domain = value.replace(/^@/, '') || null;
        break;
      default:
        claims[row.field] = value || null;
    }
  }
  return claims;
}

/** Equal for two rules that accept exactly the same tokens. */
export function claimsKey(claims: FederationMatchClaims): string {
  return JSON.stringify([
    claims.sub_exact || null,
    claims.sub_prefix || null,
    claims.email?.toLowerCase() || null,
    claims.email_domain?.toLowerCase() || null,
    [...(claims.groups_any ?? [])].sort(),
    [...(claims.audiences_any ?? [])].sort(),
    Object.entries(claims.exact_claims ?? {}).sort(([a], [b]) =>
      a < b ? -1 : 1,
    ),
  ]);
}

export function templateOf(draft: RuleDraft): FederationJitTemplate {
  return {
    name_prefix: draft.namePrefix.trim() || null,
    name_source: draft.nameSource,
    allowed_models: splitList(draft.models),
    allowed_upstreams: draft.upstreams,
    default_limits: filledCaps(draft.limits),
  };
}

/** Used when a new rule is left without a name. */
export function suggestedRuleName(
  draft: RuleDraft,
  issuerName: string,
): string {
  if (draft.conditions.length === 0) return 'Everyone';
  // Nobody is named yet, or a tenant ID stands for the whole provider.
  if (
    !draft.conditions.some(hasConditionValue) ||
    draft.conditions.every(({ claim }) => claim === 'tid')
  ) {
    return `${issuerName.trim() || 'Provider'} sign-in`;
  }
  const claims = claimsOf(draft);
  return (
    claims.groups_any?.[0] ||
    claims.email ||
    claims.email_domain ||
    claims.sub_exact ||
    claims.sub_prefix ||
    claims.audiences_any?.[0] ||
    Object.values(claims.exact_claims ?? {})[0] ||
    'Everyone'
  );
}

export interface RuleErrors {
  name?: string;
  conditions: Record<number, string>;
  fallback?: string;
  target?: string;
  ttl?: string;
  limits?: string;
}

function conditionError(
  row: Condition,
  rows: readonly Condition[],
  audiences: readonly string[] | null,
): string | undefined {
  const value = row.value.trim();
  if (row.field === 'exact_claim') {
    if (!row.claim.trim()) return 'Enter the claim name';
    if (!value) return 'Enter the value the claim must have';
    const twin = rows.find(
      (other) =>
        other.field === 'exact_claim' &&
        other.claim.trim() === row.claim.trim(),
    );
    return twin && twin.id !== row.id
      ? 'This claim is already listed'
      : undefined;
  }
  if (conditionIsBlank(row)) return 'Enter a value or remove this condition';
  if (row.field === 'email' && !/^\S+@\S+$/.test(value)) {
    return 'Enter a full email address';
  }
  if (row.field === 'email_domain' && !/^@?[^\s@]+$/.test(value)) {
    return 'Enter a domain, such as example.com';
  }
  if (row.field === 'audiences_any' && audiences && audiences.length > 0) {
    const unknown = listEntries(row).find((item) => !audiences.includes(item));
    if (unknown) {
      return `The identity provider does not accept “${unknown}”. Add it to its audiences first.`;
    }
  }
  return undefined;
}

export function ruleErrors(
  draft: RuleDraft,
  {
    audiences,
    nameRequired = false,
    allowBlank = false,
    github = false,
  }: {
    /** GitHub signs the tokens, so `repository` is always owner/repo. */
    github?: boolean;
    /** The provider's accepted audiences; `null` while unknown. */
    audiences: readonly string[] | null;
    nameRequired?: boolean;
    allowBlank?: boolean;
  },
): RuleErrors {
  const errors: RuleErrors = { conditions: {} };
  if (nameRequired && !draft.name.trim()) errors.name = 'Enter a name';
  for (const row of draft.conditions) {
    if (allowBlank && !hasConditionValue(row)) continue;
    const error = conditionError(row, draft.conditions, audiences);
    if (error) {
      errors.conditions[row.id] = error;
    } else if (
      github &&
      row.field === 'exact_claim' &&
      row.claim.trim() === 'repository' &&
      !/^[\w.-]+\/[\w.-]+$/.test(githubRepository(row.value))
    ) {
      errors.conditions[row.id] = 'Enter owner/repository';
    }
  }
  if (
    draft.mode === 'explicit_principal' &&
    !draft.targetPrincipalId &&
    !allowBlank
  ) {
    errors.target = 'Choose a principal';
  }
  if (
    draft.mode === 'explicit_principal' &&
    draft.allowFallbackSubject &&
    !claimsOf(draft).sub_exact
  ) {
    errors.fallback = 'This needs a “Subject is” condition';
  }
  if (draft.mode === 'jit_human' && !capsReady(draft.limits)) {
    errors.limits = 'Complete every cap';
  }
  const secs = ttlSecs(draft);
  if (!Number.isInteger(secs) || secs < 1 || secs > MAX_TTL_SECS) {
    errors.ttl = 'Enter a time between 1 second and 1 hour';
  }
  return errors;
}

export function hasRuleErrors(errors: RuleErrors): boolean {
  const { conditions, ...rest } = errors;
  return (
    Object.keys(conditions).length > 0 || Object.values(rest).some(Boolean)
  );
}

export function createRuleBody(
  draft: RuleDraft,
  issuer: { id: string; name: string },
): CreateFederationRuleInput {
  const jit = draft.mode === 'jit_human';
  return {
    issuer_id: issuer.id,
    name: draft.name.trim() || suggestedRuleName(draft, issuer.name),
    match_claims: claimsOf(draft),
    mapping_mode: draft.mode,
    target_principal_id: jit ? null : draft.targetPrincipalId,
    jit_template: jit ? templateOf(draft) : null,
    token_ttl_secs: ttlSecs(draft),
    enabled: draft.enabled,
  };
}

/** Lists, extra claims, upstreams and caps are sent only when changed. */
export function updateRuleBody(
  draft: RuleDraft,
  rule: FederationRule,
): UpdateFederationRuleInput {
  const base = ruleDraft(rule);
  const { groups_any, audiences_any, exact_claims, ...claims } =
    claimsOf(draft);
  const before = claimsOf(base);
  const jit = draft.mode === 'jit_human';
  const { allowed_upstreams, default_limits, ...template } = templateOf(draft);
  return {
    name: draft.name.trim(),
    match_claims: {
      ...claims,
      ...(sameValue(groups_any, before.groups_any) ? {} : { groups_any }),
      ...(sameValue(audiences_any, before.audiences_any)
        ? {}
        : { audiences_any }),
      ...(sameValue(exact_claims, before.exact_claims) ? {} : { exact_claims }),
    },
    mapping_mode: draft.mode,
    target_principal_id: jit ? null : draft.targetPrincipalId,
    jit_template: jit
      ? {
          ...template,
          ...(sameValue(draft.upstreams, base.upstreams)
            ? {}
            : { allowed_upstreams }),
          ...(sameValue(draft.limits, base.limits) ? {} : { default_limits }),
        }
      : null,
    token_ttl_secs: ttlSecs(draft),
    enabled: draft.enabled,
  };
}
