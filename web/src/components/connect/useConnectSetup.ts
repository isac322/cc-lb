import { useEffect, useMemo, useRef, useState } from 'react';
import {
  type FederationIssuer,
  type FederationRule,
  isPermissionDenied,
} from '../../lib/api';
import { resolveDefaultProxyOrigin } from '../../lib/proxyOrigin';
import {
  useFederationConnect,
  useFederationIssuers,
  useFederationRules,
  usePrincipals,
  useStatus,
} from '../../lib/queries';
import {
  inferAuthModeForIssuer,
  type UserAuthMode,
  validateConfigPath,
  validateEndpointInput,
  validateProfileName,
} from '../federation/setupGenerators';
import { isConnectClientId } from './clients';
import {
  type ConnectAuthKind,
  type ConnectClientId,
  type ConnectGeneratorInput,
  validateStaticProxyOrigin,
} from './connectGenerators';
import { type ConnectSearch, isPlainLine } from './connectSearch';
import type { SetupFormat } from './SetupText';

const LAST_TOOL_KEY = 'cclb.connect.tool';

function readLastTool(): ConnectClientId {
  try {
    const stored = window.localStorage.getItem(LAST_TOOL_KEY);
    return isConnectClientId(stored) ? stored : 'claude';
  } catch {
    return 'claude';
  }
}

function storeLastTool(tool: ConnectClientId) {
  try {
    window.localStorage.setItem(LAST_TOOL_KEY, tool);
  } catch {
    // Storage can be unavailable; the choice still holds for this visit.
  }
}

const DEFAULT_PROFILE = 'default';
const DEFAULT_CONFIG_PATH = '$HOME/.config/cc-lb-auth/config.toml';
const DEFAULT_ASSERTION_FILE = '/var/run/secrets/oidc/token';

/** The generators' own checks, with a short answer to what is no URL at all. */
function originError(raw: string, auth: ConnectAuthKind): string | null {
  const text = raw.trim();
  if (text && !(/^https?:\/\/[^/]/i.test(text) && URL.canParse(text)))
    return 'Enter a full URL, starting with https:// or http://.';
  if (auth === 'static') return validateStaticProxyOrigin(raw, 'Proxy origin');
  const error = validateEndpointInput(raw, 'Proxy origin', {
    allowClusterHttp: true,
  });
  return error?.includes('loopback')
    ? 'Federation requires https:// (http:// is allowed only for loopback hosts or Kubernetes Service names such as cc-lb.<namespace>.svc.cluster.local). Use Static proxy key for plain HTTP IP/LAN endpoints.'
    : error;
}

/** What the server is missing for the chosen sign-in. */
export type ConnectProblem =
  | 'federation-denied'
  | 'not-loaded'
  | 'federation-missing'
  | 'rule-missing'
  | 'keys-off'
  | 'principal-missing';

/** Without these the setup cannot work, so there is no text to copy. */
const WITHOUT_SETUP: readonly (ConnectProblem | null)[] = [
  'federation-missing',
  'rule-missing',
  'keys-off',
];

export type ConnectField =
  'origin' | 'cfAppUrl' | 'clientId' | 'tokenFile' | 'profile' | 'configPath';

/** Choices that are typed: they reach the address when the field is left. */
type TypedChoice =
  'origin' | 'access_url' | 'client_id' | 'token_file' | 'profile' | 'config';

function lineError(value: string, label: string): string | null {
  return isPlainLine(value)
    ? null
    : `${label} must be one line without backticks.`;
}

export interface ConnectSetup {
  client: ConnectClientId;
  selectClient: (client: ConnectClientId) => void;
  authKind: ConnectAuthKind;
  /** Nobody chose a sign-in, and what decides the default is not known. */
  undecided: boolean;
  selectAuth: (auth: ConnectAuthKind) => void;
  loading: boolean;
  problem: ConnectProblem | null;
  retry: () => void;
  /**
   * What the generators need, or null while there is no setup to show. A value
   * in `errors` is left out, so the generators put their example there.
   */
  input: ConnectGeneratorInput | null;
  errors: Record<ConnectField, string | null>;
  /** The first field in `errors` that blocks the copy. */
  invalidField: ConnectField | null;
  /** What the address field holds, valid or not. */
  origin: string;
  defaultOrigin: string;
  setOrigin: (origin: string) => void;
  resetOrigin: () => void;
  /** Leaving a text field: a valid value goes into the address. */
  commit: (field: TypedChoice) => void;
  /** Other hosts that the opened link, not the reader, put into the setup. */
  linkedHosts: readonly string[];
  useServerAddress: () => void;
  /** What the opened link names and the server no longer offers. */
  linkOutdated: 'an identity provider' | 'a mapping rule' | null;
  format: SetupFormat;
  setFormat: (format: SetupFormat) => void;
  issuers: readonly FederationIssuer[];
  issuer: FederationIssuer | null;
  selectIssuer: (id: string) => void;
  issuerRules: readonly FederationRule[];
  /** Empty: the server picks the rule. */
  ruleId: string;
  setRuleId: (id: string) => void;
  supportsProxyHeader: boolean;
  authMode: UserAuthMode;
  setAuthMode: (mode: UserAuthMode) => void;
  profileName: string;
  setProfileName: (name: string) => void;
  configPath: string;
  setConfigPath: (path: string) => void;
  cfAppUrl: string;
  setCfAppUrl: (url: string) => void;
  oidcClientId: string;
  setOidcClientId: (id: string) => void;
  assertionFile: string;
  setAssertionFile: (path: string) => void;
}

/**
 * Every choice behind the generated setup. The sign-in is worked out from the
 * server's own settings until the reader picks something else. Every choice is
 * in the address, so its link opens the same setup; nothing is saved on the
 * server.
 */
export function useConnectSetup(
  /** The choices in the address. */
  search: ConnectSearch,
  /** Writes changed choices to the address. */
  onChange: (change: ConnectSearch) => void,
): ConnectSetup {
  const status = useStatus();
  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  // If it cannot be read, Connect works as if nobody had set it.
  const connectQuery = useFederationConnect();
  const principalsQuery = usePrincipals();

  // The address follows a moment later, and typed text only on leaving.
  const [choices, setChoices] = useState(search);
  const seen = useRef(search);
  useEffect(() => {
    // Back, or another link to this page: take over what changed there.
    const before = seen.current;
    seen.current = search;
    const keys = new Set([
      ...Object.keys(before),
      ...Object.keys(search),
    ]) as Set<keyof ConnectSearch>;
    const changed = [...keys].filter((key) => before[key] !== search[key]);
    if (changed.length === 0) return;
    setChoices((current) => ({
      ...current,
      ...Object.fromEntries(changed.map((key) => [key, search[key]])),
    }));
  }, [search]);
  const typedHere = useRef(new Set<TypedChoice>());

  const client = choices.tool ?? readLastTool();
  // The last tool is remembered here only, so the link has to name it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs when the address names no tool.
  useEffect(() => {
    if (!search.tool) onChange({ tool: client });
  }, [search.tool]);

  const pickedAuth = choices.auth;
  const profileName = choices.profile ?? DEFAULT_PROFILE;
  const configPath = choices.config ?? DEFAULT_CONFIG_PATH;
  const oidcClientId = choices.client_id ?? '';
  const assertionFile = choices.token_file ?? DEFAULT_ASSERTION_FILE;

  // Until chosen, both follow the server's address.
  const defaultOrigin = resolveDefaultProxyOrigin(
    status.data?.public_proxy_url,
  );
  const origin = choices.origin ?? defaultOrigin;
  const cfAppUrl = choices.access_url ?? defaultOrigin;

  const keysDisabled = status.data?.proxy_keys_disabled === true;
  const connect = connectQuery.data;
  const issuers = useMemo(
    () =>
      (issuersQuery.data?.issuers ?? []).filter(
        (issuer) =>
          issuer.enabled && !connect?.hidden_issuer_ids.includes(issuer.id),
      ),
    [issuersQuery.data, connect],
  );
  const rules = useMemo(
    () => (rulesQuery.data?.rules ?? []).filter((rule) => rule.enabled),
    [rulesQuery.data],
  );
  // What was read before a failed refresh still counts.
  const federationError =
    (issuersQuery.isError && !issuersQuery.data) ||
    (rulesQuery.isError && !rulesQuery.data);
  // A role that may not read federation still gets the static key.
  const failed = (query: { data: unknown; isError: boolean; error: unknown }) =>
    query.isError && !query.data && !isPermissionDenied(query.error);
  const statusFailed = failed(status);
  const notLoaded = statusFailed || failed(issuersQuery) || failed(rulesQuery);
  const federationPending =
    !federationError &&
    (issuersQuery.isPending || rulesQuery.isPending || connectQuery.isPending);
  // The admin's default counts only while somebody can sign in through it.
  const working = issuers.filter((candidate) =>
    rules.some((rule) => rule.issuer_id === candidate.id),
  );
  const workingIssuer =
    working.find((candidate) => candidate.id === connect?.default_issuer_id) ??
    working[0] ??
    null;

  const authKind =
    pickedAuth ??
    (keysDisabled || (!federationError && workingIssuer)
      ? 'federation'
      : 'static');
  const issuer =
    issuers.find((candidate) => candidate.id === choices.issuer) ??
    workingIssuer ??
    issuers[0] ??
    null;
  const issuerRules = useMemo(
    () => (issuer ? rules.filter((rule) => rule.issuer_id === issuer.id) : []),
    [issuer, rules],
  );
  const rule =
    issuerRules.find((candidate) => candidate.id === choices.rule) ?? null;

  const supportsProxyHeader =
    Boolean(issuer?.proxy_header?.trim()) && issuerRules.length > 0;
  const inferredMode = inferAuthModeForIssuer(issuer);
  const authMode: UserAuthMode =
    choices.mode && (choices.mode !== 'proxy_header' || supportsProxyHeader)
      ? choices.mode
      : inferredMode === 'proxy_header' && !supportsProxyHeader
        ? 'cloudflare_access'
        : inferredMode;

  const usesHelper = authKind === 'federation' && authMode !== 'proxy_header';
  const errors: ConnectSetup['errors'] = {
    origin: originError(origin, authKind),
    profile: usesHelper ? validateProfileName(profileName) : null,
    configPath: usesHelper ? validateConfigPath(configPath) : null,
    cfAppUrl:
      usesHelper && authMode === 'cloudflare_access'
        ? validateEndpointInput(cfAppUrl, 'Access application URL')
        : null,
    clientId:
      usesHelper && authMode === 'oidc'
        ? lineError(oidcClientId, 'OIDC client ID')
        : null,
    tokenFile:
      usesHelper && authMode === 'workload_file'
        ? lineError(assertionFile, 'Assertion token file path')
        : null,
  };

  const loading =
    status.isPending ||
    (federationPending &&
      (authKind === 'federation' || pickedAuth === undefined));
  const undecided = pickedAuth === undefined && (loading || notLoaded);
  const problem = ((): ConnectProblem | null => {
    if (loading) return null;
    if (undecided) return 'not-loaded';
    if (authKind === 'static') {
      if (statusFailed) return 'not-loaded';
      if (keysDisabled) return 'keys-off';
      return principalsQuery.data?.principals.length === 0
        ? 'principal-missing'
        : null;
    }
    if (
      isPermissionDenied(issuersQuery.error) ||
      isPermissionDenied(rulesQuery.error)
    ) {
      return 'federation-denied';
    }
    if (notLoaded) return 'not-loaded';
    if (!workingIssuer) return 'federation-missing';
    return issuerRules.length === 0 ? 'rule-missing' : null;
  })();
  const hasSetup = !loading && !undecided && !WITHOUT_SETUP.includes(problem);
  const fields: readonly ConnectField[] = [
    'origin',
    'cfAppUrl',
    'clientId',
    'tokenFile',
    'profile',
    'configPath',
  ];
  const invalidField = hasSetup
    ? (fields.find((field) => errors[field] !== null) ?? null)
    : null;

  const input: ConnectGeneratorInput | null = hasSetup
    ? {
        authKind,
        client,
        proxyOrigin: errors.origin ? '' : origin,
        adminOrigin: window.location.origin,
        federation: {
          authMode,
          profileName: errors.profile ? '' : profileName,
          configPath: errors.configPath ? '' : configPath,
          issuer,
          rule: authMode === 'proxy_header' ? null : rule,
          cfAppUrl: errors.cfAppUrl ? '' : cfAppUrl,
          oidcClientId: errors.clientId ? '' : oidcClientId,
          assertionFilePath: errors.tokenFile ? '' : assertionFile,
        },
      }
    : null;

  const write = (change: ConnectSearch) => {
    setChoices((current) => ({ ...current, ...change }));
    onChange(change);
  };
  /**
   * A choice under Options also names what it was made for, so the link keeps
   * its meaning when the server's default sign-in changes.
   */
  const choose = (change: ConnectSearch) =>
    write({
      ...(loading || undecided
        ? {}
        : authKind === 'static'
          ? { auth: authKind }
          : { auth: authKind, issuer: issuer?.id }),
      ...change,
    });
  const type = (field: TypedChoice) => (value: string) => {
    typedHere.current.add(field);
    setChoices((current) => ({ ...current, [field]: value }));
  };
  const typed: Record<
    TypedChoice,
    { fallback: string; error: string | null; optional?: boolean }
  > = {
    origin: { fallback: defaultOrigin, error: errors.origin, optional: true },
    access_url: { fallback: defaultOrigin, error: errors.cfAppUrl },
    client_id: { fallback: '', error: errors.clientId },
    token_file: { fallback: DEFAULT_ASSERTION_FILE, error: errors.tokenFile },
    profile: { fallback: DEFAULT_PROFILE, error: errors.profile },
    config: { fallback: DEFAULT_CONFIG_PATH, error: errors.configPath },
  };
  const fromLink = (field: 'origin' | 'access_url', value: string) =>
    choices[field] !== undefined &&
    value !== defaultOrigin &&
    !typedHere.current.has(field);
  const linkedHosts =
    hasSetup && !status.isPending
      ? [
          ...(fromLink('origin', origin) && !errors.origin ? [origin] : []),
          ...(usesHelper &&
          authMode === 'cloudflare_access' &&
          fromLink('access_url', cfAppUrl) &&
          !errors.cfAppUrl
            ? [cfAppUrl]
            : []),
        ].map((url) => new URL(url).host)
      : [];

  return {
    client,
    selectClient(next) {
      storeLastTool(next);
      write({ tool: next });
    },
    authKind,
    undecided,
    selectAuth(next) {
      choose({
        auth: next,
        ...(next === 'federation' ? { issuer: issuer?.id } : {}),
      });
    },
    loading,
    problem,
    retry() {
      void status.refetch();
      void issuersQuery.refetch();
      void rulesQuery.refetch();
      void connectQuery.refetch();
    },
    input,
    errors,
    invalidField,
    origin,
    defaultOrigin,
    setOrigin: type('origin'),
    resetOrigin() {
      choose({ origin: undefined });
    },
    commit(field) {
      const value = choices[field]?.trim();
      if (value === undefined) return;
      const { fallback, error, optional } = typed[field];
      const next = value && value !== fallback ? value : undefined;
      // A wrong value stays in its field, where its error is.
      if (error && (value || !optional)) return;
      if (next === search[field]) {
        setChoices((current) => ({ ...current, [field]: next }));
        return;
      }
      choose({ [field]: next });
    },
    linkedHosts: [...new Set(linkedHosts)],
    useServerAddress() {
      choose({ origin: undefined, access_url: undefined });
    },
    linkOutdated:
      !hasSetup || authKind !== 'federation'
        ? null
        : choices.issuer && issuer?.id !== choices.issuer
          ? 'an identity provider'
          : choices.rule && authMode !== 'proxy_header' && !rule
            ? 'a mapping rule'
            : null,
    format: choices.output ?? 'prompt',
    setFormat(next) {
      choose({ output: next === 'prompt' ? undefined : next });
    },
    issuers,
    issuer,
    selectIssuer(next) {
      choose({ issuer: next, rule: undefined, mode: undefined });
    },
    issuerRules,
    ruleId: rule?.id ?? '',
    setRuleId(next) {
      choose({ rule: next || undefined });
    },
    supportsProxyHeader,
    authMode,
    setAuthMode(next) {
      choose({ mode: next });
    },
    profileName,
    setProfileName: type('profile'),
    configPath,
    setConfigPath: type('config'),
    cfAppUrl,
    setCfAppUrl: type('access_url'),
    oidcClientId,
    setOidcClientId: type('client_id'),
    assertionFile,
    setAssertionFile: type('token_file'),
  };
}
