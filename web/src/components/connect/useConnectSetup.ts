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
import {
  type ConnectAddress,
  type ConnectKey,
  type ConnectSearch,
  isLinkable,
  readConnectAddress,
  sameChoices,
  type TypedChoice,
} from './connectSearch';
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

/** The generators' own checks, in words that fit one line at the field. */
function urlError(
  raw: string,
  check: (raw: string, label: string) => string | null,
  /** What to say about plain http where only https works. */
  httpsOnly: string,
): string | null {
  const text = raw.trim();
  if (text && !(/^https?:\/\/[^/]/i.test(text) && URL.canParse(text)))
    return 'Enter a full URL with https:// or http://.';
  const error = check(raw, 'The URL') ?? charsError(raw);
  if (error?.includes('loopback')) return httpsOnly;
  return error?.includes('brackets')
    ? 'The URL must not contain brackets.'
    : error;
}

function originError(raw: string, auth: ConnectAuthKind): string | null {
  return urlError(
    raw,
    auth === 'static'
      ? validateStaticProxyOrigin
      : (value, label) =>
          validateEndpointInput(value, label, { allowClusterHttp: true }),
    'Federation requires https:// here.',
  );
}

/** What would break out of its line or its quotes in the generated text. */
function charsError(value: string): string | null {
  return /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}`]/u.test(value.trim())
    ? 'Remove backticks and hidden characters.'
    : null;
}

/** The commands quote the path, and no shell expands a quoted `~`. */
function fromHome(path: string): string {
  return path.trim().replace(/^~\//, '$HOME/');
}

/** What is missing for the chosen sign-in. */
export type ConnectProblem =
  | 'federation-denied'
  | 'address-denied'
  | 'not-loaded'
  | 'federation-missing'
  | 'rule-missing'
  | 'keys-off'
  | 'principal-missing';
/** Without these the setup cannot work, so there is no text to copy. */
const WITHOUT_SETUP: readonly (ConnectProblem | null)[] = [
  'federation-denied',
  'address-denied',
  'federation-missing',
  'rule-missing',
  'keys-off',
];

export type ConnectField =
  'origin' | 'cfAppUrl' | 'clientId' | 'tokenFile' | 'profile' | 'configPath';

/** What belongs to one identity provider and means nothing for another. */
const PROVIDER_CHOICES = {
  issuer: undefined,
  rule: undefined,
  mode: undefined,
  access_url: undefined,
  client_id: undefined,
  token_file: undefined,
} satisfies ConnectSearch;

/** What a notice about a link calls each value. */
const CHOICE_NAMES: Record<ConnectKey, string> = {
  tool: 'Tool',
  auth: 'Authentication method',
  issuer: 'Identity provider',
  rule: 'Mapping rule',
  mode: 'Auth mode',
  origin: 'Proxy origin',
  access_url: 'Access application URL',
  client_id: 'OIDC client ID',
  token_file: 'Assertion token file path',
  profile: 'Profile name',
  config: 'Config path',
  output: 'Output',
};

/** Whether two addresses lead to the same place: case and a last slash do not count. */
function sameAddress(left: string, right: string): boolean {
  const plain = (url: string) =>
    (URL.canParse(url) ? new URL(url).href : url).replace(/\/+$/, '');
  return plain(left) === plain(right);
}

const TYPED_KEY = 'cclb.connect.typed';

/** What this browser session typed itself, which needs no warning later. */
function readTyped(): readonly string[] {
  try {
    const stored: unknown = JSON.parse(
      window.sessionStorage.getItem(TYPED_KEY) ?? '[]',
    );
    return Array.isArray(stored) ? stored : [];
  } catch {
    return [];
  }
}

function storeTyped(typed: readonly string[]) {
  try {
    window.sessionStorage.setItem(TYPED_KEY, JSON.stringify(typed));
  } catch {
    // Storage can be unavailable; the values still count for this visit.
  }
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
  /** Why `not-loaded`. */
  error: unknown;
  retry: () => void;
  /**
   * What the generators need, or null while there is no setup to show. A value
   * in `errors` is left out, so the generators put their example there.
   */
  input: ConnectGeneratorInput | null;
  errors: Record<ConnectField, string | null>;
  /** Values that a copied link will not hold. */
  leftOut: Record<ConnectField, boolean>;
  /** The first field in `errors` that blocks the copy. */
  invalidField: ConnectField | null;
  /** What the address field holds, valid or not. */
  origin: string;
  defaultOrigin: string;
  setOrigin: (origin: string) => void;
  resetOrigin: () => void;
  /** Leaving a text field: a valid value goes into the address. */
  commit: (field: TypedChoice) => void;
  /** Typed values that the opened link, not the reader, put into the setup. */
  linkValues: readonly { name: string; value: string }[];
  /** One of them is another address than this server's. */
  linkAddress: boolean;
  /** False when no address would be left. */
  canDropLinkValues: boolean;
  dropLinkValues: () => void;
  /** What the opened link names and the server no longer offers. */
  linkOutdated: 'an identity provider' | 'a mapping rule' | null;
  /** Names of what the opened link holds and Connect cannot use. */
  linkUnusable: readonly string[];
  /** Takes those out of the address; the setup stays as it is. */
  dropUnusable: () => void;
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
  /** The address as it was opened. */
  address: ConnectAddress,
  /** Writes changed choices to the address. */
  onChange: (change: ConnectSearch) => void,
): ConnectSetup {
  const status = useStatus();
  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  // If it cannot be read, Connect works as if nobody had set it.
  const connectQuery = useFederationConnect();
  const principalsQuery = usePrincipals();

  const { search, unusable } = useMemo(
    () => readConnectAddress(address),
    [address],
  );
  // The address follows a moment later, and typed text only on leaving. Text
  // that no link may hold stays here alone.
  const [choices, setChoices] = useState(search);
  const seen = useRef(search);
  // Written here and not seen in the address yet.
  const sent = useRef<ConnectSearch[]>([]);
  useEffect(() => {
    if (sameChoices(seen.current, search)) return;
    seen.current = search;
    const own = sent.current
      .map((entry) => sameChoices(entry, search))
      .lastIndexOf(true);
    if (own >= 0) {
      sent.current.splice(0, own + 1);
      return;
    }
    // Back, or another link to this page: start from what it says.
    sent.current = [];
    setChoices(search);
  }, [search]);
  const write = (change: ConnectSearch) => {
    const before = sent.current.at(-1) ?? search;
    const after = { ...before, ...change };
    if (!sameChoices(before, after)) sent.current.push(after);
    setChoices((current) => ({ ...current, ...change }));
    onChange(change);
  };
  const [typedHere, setTypedHere] = useState(readTyped);

  const client = choices.tool ?? readLastTool();
  const pickedAuth = choices.auth;
  const profileName = choices.profile ?? DEFAULT_PROFILE;
  const configPath = choices.config ?? DEFAULT_CONFIG_PATH;

  // Empty while the server's address is not known: it is never guessed.
  const defaultOrigin = status.data
    ? resolveDefaultProxyOrigin(status.data.public_proxy_url)
    : '';
  const origin = choices.origin ?? defaultOrigin;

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
  const named = issuers.find((candidate) => candidate.id === choices.issuer);
  // What a link chose for a provider that is gone does not fit another one.
  const issuerGone =
    issuersQuery.data !== undefined &&
    !named &&
    (choices.issuer !== undefined || unusable.includes('issuer'));
  const own: ConnectSearch = issuerGone ? {} : choices;
  const oidcClientId = own.client_id ?? '';
  const assertionFile = own.token_file ?? DEFAULT_ASSERTION_FILE;
  const cfAppUrl = own.access_url ?? defaultOrigin;
  const issuer = named ?? workingIssuer ?? issuers[0] ?? null;
  const issuerRules = useMemo(
    () => (issuer ? rules.filter((rule) => rule.issuer_id === issuer.id) : []),
    [issuer, rules],
  );
  const rule =
    issuerRules.find((candidate) => candidate.id === own.rule) ?? null;

  const supportsProxyHeader =
    Boolean(issuer?.proxy_header?.trim()) && issuerRules.length > 0;
  const inferredMode = inferAuthModeForIssuer(issuer);
  const authMode: UserAuthMode =
    own.mode && (own.mode !== 'proxy_header' || supportsProxyHeader)
      ? own.mode
      : inferredMode === 'proxy_header' && !supportsProxyHeader
        ? 'cloudflare_access'
        : inferredMode;

  const usesHelper = authKind === 'federation' && authMode !== 'proxy_header';
  const inUse: Record<TypedChoice, boolean> = {
    origin: true,
    access_url: usesHelper && authMode === 'cloudflare_access',
    client_id: usesHelper && authMode === 'oidc',
    token_file: usesHelper && authMode === 'workload_file',
    profile: usesHelper,
    config: usesHelper,
  };
  const hasAddress =
    Boolean(origin.trim()) && (!inUse.access_url || Boolean(cfAppUrl.trim()));
  const addressUnknown = !status.data && !hasAddress;
  const errors: ConnectSetup['errors'] = {
    origin: addressUnknown ? null : originError(origin, authKind),
    profile:
      inUse.profile && validateProfileName(profileName) !== null
        ? profileName.trim()
          ? 'May contain only letters, digits, ., _ and -.'
          : 'Profile name is required.'
        : null,
    configPath: inUse.config ? charsError(configPath) : null,
    cfAppUrl:
      inUse.access_url && !addressUnknown
        ? urlError(
            cfAppUrl,
            validateEndpointInput,
            'The URL must start with https://.',
          )
        : null,
    clientId: inUse.client_id ? charsError(oidcClientId) : null,
    tokenFile: inUse.token_file ? charsError(assertionFile) : null,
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
      if (addressUnknown) return 'address-denied';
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
    if (issuerRules.length === 0) return 'rule-missing';
    return addressUnknown ? 'address-denied' : null;
  })();
  const hasSetup =
    !loading &&
    !undecided &&
    !addressUnknown &&
    !(authKind === 'federation' && federationError) &&
    !WITHOUT_SETUP.includes(problem);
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
          configPath: errors.configPath ? '' : fromHome(configPath),
          issuer,
          rule: authMode === 'proxy_header' ? null : rule,
          cfAppUrl: errors.cfAppUrl ? '' : cfAppUrl,
          oidcClientId: errors.clientId ? '' : oidcClientId,
          assertionFilePath: errors.tokenFile ? '' : assertionFile,
        },
      }
    : null;

  // The address names the setup on screen, so that it says the same to someone
  // whose role or last tool would lead to another one.
  const settled =
    input !== null &&
    ![status, issuersQuery, rulesQuery, connectQuery].some(
      ({ isPending }) => isPending,
    );
  const unnamed = (key: ConnectKey) =>
    address[key] === undefined && choices[key] === undefined;
  const toolToName = unnamed('tool') ? client : undefined;
  const authToName = settled && unnamed('auth') ? authKind : undefined;
  const issuerToName =
    settled && authKind === 'federation' && unnamed('issuer')
      ? issuer?.id
      : undefined;
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs when something has no name yet.
  useEffect(() => {
    if (!toolToName && !authToName && !issuerToName) return;
    write({
      ...(toolToName && { tool: toolToName }),
      ...(authToName && { auth: authToName }),
      ...(issuerToName && { issuer: issuerToName }),
    });
  }, [toolToName, authToName, issuerToName]);

  /**
   * A choice under Options also names what it was made for, so the link keeps
   * its meaning when the server's default sign-in changes.
   */
  const choose = (change: ConnectSearch) =>
    write({
      ...(issuerGone ? PROVIDER_CHOICES : {}),
      ...(loading || undecided
        ? {}
        : authKind === 'static'
          ? { auth: authKind }
          : { auth: authKind, issuer: issuer?.id }),
      ...change,
    });
  const type = (field: TypedChoice) => (value: string) => {
    // The first own value for this provider ends what the link chose.
    if (issuerGone && field in PROVIDER_CHOICES) choose({});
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
  const values: Record<TypedChoice, string> = {
    origin,
    access_url: cfAppUrl,
    client_id: oidcClientId,
    token_file: assertionFile,
    profile: profileName,
    config: configPath,
  };
  const isDefault = (field: TypedChoice, value: string) =>
    field === 'origin' || field === 'access_url'
      ? sameAddress(value, defaultOrigin)
      : (field === 'config' ? fromHome(value) : value) ===
        typed[field].fallback;
  /** The value works here, but no link may hold it. */
  const leftOut = (field: TypedChoice) =>
    inUse[field] &&
    !typed[field].error &&
    values[field].trim() !== '' &&
    !isDefault(field, values[field].trim()) &&
    !isLinkable(field, values[field].trim());
  // In the address, and not put there by this reader.
  const fromLink = (Object.keys(values) as TypedChoice[]).filter(
    (field) =>
      hasSetup &&
      inUse[field] &&
      !typed[field].error &&
      own[field] !== undefined &&
      own[field] === search[field] &&
      !isDefault(field, values[field]) &&
      !typedHere.includes(`${field}=${values[field]}`),
  );
  const linksAddress =
    fromLink.includes('origin') || fromLink.includes('access_url');
  const ruleGone =
    authMode !== 'proxy_header' &&
    !rule &&
    (own.rule !== undefined || unusable.includes('rule'));
  const modeGone = own.mode === 'proxy_header' && !supportsProxyHeader;

  return {
    client,
    selectClient(next) {
      storeLastTool(next);
      if (next !== search.tool) write({ tool: next });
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
    error: [status, issuersQuery, rulesQuery].find(failed)?.error,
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
      const { error, optional } = typed[field];
      const next = value && !isDefault(field, value) ? value : undefined;
      // A wrong value stays in its field, where its error is.
      if (error && (value || !optional)) return;
      const linked = next && isLinkable(field, next) ? next : undefined;
      if (linked !== search[field] || unusable.includes(field)) {
        if (linked) {
          const typedNow = [...typedHere.slice(-19), `${field}=${linked}`];
          setTypedHere(typedNow);
          storeTyped(typedNow);
        }
        choose({ [field]: linked });
      }
      setChoices((current) => ({ ...current, [field]: next }));
    },
    leftOut: {
      origin: leftOut('origin'),
      cfAppUrl: leftOut('access_url'),
      clientId: leftOut('client_id'),
      tokenFile: leftOut('token_file'),
      profile: false,
      configPath: leftOut('config'),
    },
    linkValues: fromLink.map((field) => ({
      name: CHOICE_NAMES[field],
      value: values[field],
    })),
    linkAddress: status.data !== undefined && linksAddress,
    canDropLinkValues: status.data !== undefined || !linksAddress,
    dropLinkValues() {
      choose(Object.fromEntries(fromLink.map((field) => [field, undefined])));
    },
    linkOutdated:
      !hasSetup || authKind !== 'federation'
        ? null
        : issuerGone
          ? 'an identity provider'
          : ruleGone
            ? 'a mapping rule'
            : null,
    linkUnusable: hasSetup
      ? [
          ...unusable.filter((key) =>
            key in PROVIDER_CHOICES
              ? // One notice for a provider or rule that is gone.
                authKind === 'federation' &&
                !issuerGone &&
                key !== 'rule' &&
                key !== 'issuer'
              : true,
          ),
          ...(modeGone && authKind === 'federation' ? ['mode' as const] : []),
        ].map((key) => CHOICE_NAMES[key])
      : [],
    dropUnusable() {
      write({
        ...Object.fromEntries(unusable.map((key) => [key, undefined])),
        ...(modeGone ? { mode: undefined } : {}),
      });
    },
    format: choices.output ?? 'prompt',
    setFormat(next) {
      choose({ output: next === 'prompt' ? undefined : next });
    },
    issuers,
    issuer,
    selectIssuer(next) {
      // Picking the shown one again changes nothing.
      if (next === issuer?.id && !issuerGone) return;
      choose({ ...PROVIDER_CHOICES, issuer: next });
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
