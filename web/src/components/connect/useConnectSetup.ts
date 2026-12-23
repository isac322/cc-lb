import { useEffect, useMemo, useState } from 'react';
import {
  type FederationIssuer,
  type FederationRule,
  isPermissionDenied,
} from '../../lib/api';
import { resolveDefaultProxyOrigin } from '../../lib/proxyOrigin';
import {
  type Principal,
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
  type ConnectAudience,
  type ConnectAuthKind,
  type ConnectClientId,
  type ConnectGeneratorInput,
  validateStaticProxyOrigin,
} from './connectGenerators';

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

const ACCESS_APP_KEY = 'cclb.connect.accessApp';

/** The Access application last used with an identity provider, if any. */
function readAccessApp(issuerId: string): string {
  try {
    return window.localStorage.getItem(`${ACCESS_APP_KEY}.${issuerId}`) ?? '';
  } catch {
    return '';
  }
}

function storeAccessApp(issuerId: string, url: string) {
  try {
    window.localStorage.setItem(`${ACCESS_APP_KEY}.${issuerId}`, url);
  } catch {
    // Storage can be unavailable; the address still holds for this visit.
  }
}

/** Checks the address `cloudflared` signs in to; null when it is usable. */
export function accessAppError(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed && !/^https:\/\//i.test(trimmed)) {
    return 'The address must start with https://.';
  }
  const error = validateEndpointInput(trimmed, 'The address');
  if (error) return error;
  return new URL(trimmed).hostname.endsWith('.cloudflareaccess.com')
    ? 'This is the address of your Cloudflare team. Enter the one of the application.'
    : null;
}

const DEFAULT_PROFILE = 'default';
const DEFAULT_CONFIG_PATH = '$HOME/.config/cc-lb-auth/config.toml';
const DEFAULT_ASSERTION_FILE = '/var/run/secrets/oidc/token';

/** What stands between the reader and the generated text, if anything. */
export type ConnectGate =
  | 'ready'
  | 'loading'
  | 'invalid'
  | 'federation-denied'
  | 'federation-error'
  | 'federation-missing'
  | 'people-missing'
  | 'rule-missing'
  | 'access-app-missing'
  | 'keys-off'
  | 'principal-missing';

export interface ConnectFieldErrors {
  origin: string | null;
  profile: string | null;
  configPath: string | null;
  cfAppUrl: string | null;
}

export interface ConnectSetup {
  client: ConnectClientId;
  selectClient: (client: ConnectClientId) => void;
  authKind: ConnectAuthKind;
  selectAuth: (auth: ConnectAuthKind) => void;
  audience: ConnectAudience;
  setAudience: (audience: ConnectAudience) => void;

  gate: ConnectGate;
  /** The first problem in `errors`; `cfAppUrl` has its own gate. */
  error: string | null;
  errors: ConnectFieldErrors;
  /** Everything the generators need; only meaningful when `gate` is ready. */
  input: ConnectGeneratorInput;
  statusPending: boolean;
  keysDisabled: boolean;
  principals: readonly Principal[];
  retryFederation: () => void;

  /** What the address field holds, valid or not. */
  origin: string;
  /** The last usable address. */
  shownOrigin: string;
  defaultOrigin: string;
  /** Where `defaultOrigin` comes from; `unread` when the server's setting is unknown. */
  defaultOriginSource: 'server' | 'unset' | 'unread';
  setOrigin: (origin: string) => void;
  /** Leaving the field: an empty one returns to the server's address. */
  commitOrigin: () => void;
  resetOrigin: () => void;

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
  /**
   * The Access application `cloudflared` signs in to, or null when the sign-in
   * needs none. Empty until the reader or a link gives it: it is often not the
   * proxy itself, and the server does not know it.
   */
  cfAppUrl: string | null;
  setCfAppUrl: (url: string) => void;
  oidcClientId: string;
  setOidcClientId: (id: string) => void;
  assertionFile: string;
  setAssertionFile: (path: string) => void;
  /** Advanced values that differ from the defaults, in words. */
  changes: readonly string[];
  resetAdvanced: () => void;
}

/** Hosts that issue tokens to machines and never sign a person in. */
const WORKLOAD_ISSUER =
  /token\.actions\.githubusercontent\.com|kubernetes|\bk8s\b|oidc\.eks\.|oic\..*azure\.com|container\.googleapis\.com|accounts\.gcp|sts\.amazonaws\.com/i;
const WORKLOAD_SUBJECT = /^(system:serviceaccount:|repo:)/;

function isWorkloadRule({ match_claims: claims }: FederationRule): boolean {
  return (
    WORKLOAD_SUBJECT.test(claims.sub_exact ?? claims.sub_prefix ?? '') ||
    claims.exact_claims?.repository !== undefined
  );
}

/** Whether only machines sign in here: known by its address or by its rules. */
function isWorkloadIssuer(
  issuer: FederationIssuer,
  rules: readonly FederationRule[],
): boolean {
  if (WORKLOAD_ISSUER.test(issuer.issuer_url)) return true;
  const own = rules.filter((rule) => rule.issuer_id === issuer.id);
  return own.length > 0 && own.every(isWorkloadRule);
}

function federationOriginError(raw: string): string | null {
  const error = validateEndpointInput(raw, 'Public proxy URL', {
    allowClusterHttp: true,
  });
  return error?.includes('loopback')
    ? 'Federated sign-in needs https://. Plain http:// works only for this machine or for Kubernetes Service names such as cc-lb.<namespace>.svc.cluster.local. Use a proxy key for other http:// addresses.'
    : error;
}

/**
 * Every choice behind the generated setup. The sign-in is worked out from the
 * server's own settings until the reader picks something else; nothing here is
 * saved on the server.
 */
export function useConnectSetup({
  auth,
  tool,
  issuer: linkedIssuerId,
  accessApp: linkedAccessApp,
  onAuthChange,
  onToolChange,
  onIssuerChange,
}: {
  auth: ConnectAuthKind | undefined;
  tool: ConnectClientId | undefined;
  /** Identity provider and Access application of a link an admin sent. */
  issuer: string | undefined;
  accessApp: string | undefined;
  onAuthChange: (auth: ConnectAuthKind) => void;
  onToolChange: (tool: ConnectClientId) => void;
  onIssuerChange: (issuerId: string) => void;
}): ConnectSetup {
  const status = useStatus();
  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  const principalsQuery = usePrincipals();

  const [pickedAuth, setPickedAuth] = useState(auth);
  const [client, setClient] = useState<ConnectClientId>(
    () => tool ?? readLastTool(),
  );
  useEffect(() => {
    if (auth) setPickedAuth(auth);
  }, [auth]);
  useEffect(() => {
    if (tool) setClient(tool);
  }, [tool]);

  const [audience, setAudience] = useState<ConnectAudience>('self');
  const [issuerId, setIssuerId] = useState(linkedIssuerId ?? '');
  useEffect(() => {
    if (linkedIssuerId) setIssuerId(linkedIssuerId);
  }, [linkedIssuerId]);
  const [ruleId, setRuleId] = useState('');
  const [pickedMode, setPickedMode] = useState<UserAuthMode | null>(null);
  const [profileName, setProfileName] = useState(DEFAULT_PROFILE);
  const [configPath, setConfigPath] = useState(DEFAULT_CONFIG_PATH);
  // By identity provider, because each has its own Access application.
  const [typedAccessApps, setTypedAccessApps] = useState<
    Readonly<Record<string, string>>
  >({});
  const [oidcClientId, setOidcClientId] = useState('');
  const [assertionFile, setAssertionFile] = useState(DEFAULT_ASSERTION_FILE);

  // What is typed, and the last address that was usable on its own.
  const defaultOrigin = resolveDefaultProxyOrigin(
    status.data?.public_proxy_url,
  );
  const [typedOrigin, setTypedOrigin] = useState<string | null>(null);
  const [lastValidOrigin, setLastValidOrigin] = useState<string | null>(null);
  const origin = typedOrigin ?? defaultOrigin;
  const shownOrigin = lastValidOrigin ?? defaultOrigin;

  const keysDisabled = status.data?.proxy_keys_disabled === true;
  const issuers = useMemo(
    () => (issuersQuery.data?.issuers ?? []).filter((issuer) => issuer.enabled),
    [issuersQuery.data],
  );
  const rules = useMemo(
    () => (rulesQuery.data?.rules ?? []).filter((rule) => rule.enabled),
    [rulesQuery.data],
  );
  const federationError = Boolean(issuersQuery.isError || rulesQuery.isError);
  const federationPending =
    !federationError && (issuersQuery.isPending || rulesQuery.isPending);
  const federationWorks = rules.some((rule) =>
    issuers.some((issuer) => issuer.id === rule.issuer_id),
  );
  // The reader is a person until they say otherwise, so an issuer for
  // machines is only ever used when it was picked.
  const peopleIssuers = issuers.filter(
    (candidate) => !isWorkloadIssuer(candidate, rules),
  );
  const peopleIssuer =
    peopleIssuers.find((candidate) =>
      rules.some((rule) => rule.issuer_id === candidate.id),
    ) ?? null;

  // Unreadable federation settings are said, not taken for "there are none".
  const suggestedAuth: ConnectAuthKind =
    keysDisabled || federationError || peopleIssuer ? 'federation' : 'static';
  const authKind = pickedAuth ?? suggestedAuth;

  const issuer =
    issuers.find((candidate) => candidate.id === issuerId) ??
    peopleIssuer ??
    peopleIssuers[0] ??
    null;
  const issuerRules = useMemo(
    () => (issuer ? rules.filter((rule) => rule.issuer_id === issuer.id) : []),
    [issuer, rules],
  );
  const rule = issuerRules.find((candidate) => candidate.id === ruleId) ?? null;
  const supportsProxyHeader =
    Boolean(issuer?.proxy_header?.trim()) && issuerRules.length > 0;
  const inferredMode =
    issuer && isWorkloadIssuer(issuer, rules)
      ? 'workload_file'
      : inferAuthModeForIssuer(issuer);
  const authMode: UserAuthMode =
    pickedMode && (pickedMode !== 'proxy_header' || supportsProxyHeader)
      ? pickedMode
      : inferredMode === 'proxy_header' && !supportsProxyHeader
        ? 'cloudflare_access'
        : inferredMode;

  const accessIssuerId =
    authKind === 'federation' && authMode === 'cloudflare_access'
      ? issuer?.id
      : undefined;
  const storedAccessApp = useMemo(
    () => (accessIssuerId ? readAccessApp(accessIssuerId) : ''),
    [accessIssuerId],
  );
  const cfAppUrl = accessIssuerId
    ? (typedAccessApps[accessIssuerId] ??
      (linkedIssuerId === undefined || linkedIssuerId === accessIssuerId
        ? linkedAccessApp
        : undefined) ??
      storedAccessApp)
    : null;
  const accessAppIssue = cfAppUrl === null ? null : accessAppError(cfAppUrl);
  useEffect(() => {
    if (accessIssuerId && cfAppUrl && !accessAppIssue) {
      storeAccessApp(accessIssuerId, cfAppUrl.trim());
    }
  }, [accessIssuerId, cfAppUrl, accessAppIssue]);

  const usesHelper = authKind === 'federation' && authMode !== 'proxy_header';
  const errors: ConnectFieldErrors = {
    origin:
      authKind === 'static'
        ? validateStaticProxyOrigin(origin, 'Public proxy URL')
        : federationOriginError(origin),
    profile: usesHelper ? validateProfileName(profileName) : null,
    configPath: usesHelper ? validateConfigPath(configPath) : null,
    cfAppUrl: accessAppIssue,
  };
  const error = errors.origin ?? errors.profile ?? errors.configPath;

  const principals = principalsQuery.data?.principals;
  const gate = ((): ConnectGate => {
    if (status.isPending) return 'loading';
    if (pickedAuth === undefined && !keysDisabled && federationPending) {
      return 'loading';
    }
    if (authKind === 'federation') {
      if (
        isPermissionDenied(issuersQuery.error) ||
        isPermissionDenied(rulesQuery.error)
      ) {
        return 'federation-denied';
      }
      if (federationError) return 'federation-error';
      if (federationPending) return 'loading';
      if (!federationWorks) return 'federation-missing';
      if (!issuer) return 'people-missing';
      if (issuerRules.length === 0) return 'rule-missing';
    } else {
      if (keysDisabled) return 'keys-off';
      if (principalsQuery.isPending) return 'loading';
      if (principals && !principals.some((p) => p.enabled !== false)) {
        return 'principal-missing';
      }
    }
    if (error) return 'invalid';
    return accessAppIssue ? 'access-app-missing' : 'ready';
  })();

  const serverVersion = status.data?.version;
  const input = useMemo(
    (): ConnectGeneratorInput => ({
      authKind,
      client,
      proxyOrigin: origin,
      adminOrigin: window.location.origin,
      audience,
      serverVersion,
      federation: {
        authMode,
        profileName,
        configPath,
        issuer,
        rule: authMode === 'proxy_header' ? null : rule,
        candidateRules: issuerRules,
        cfAppUrl: cfAppUrl ?? '',
        oidcClientId,
        assertionFilePath: assertionFile,
      },
    }),
    [
      authKind,
      client,
      origin,
      audience,
      serverVersion,
      authMode,
      profileName,
      configPath,
      issuer,
      rule,
      issuerRules,
      cfAppUrl,
      oidcClientId,
      assertionFile,
    ],
  );

  // Values that differ from what the page would choose, named so that a
  // changed setup is never copied unseen.
  const changes: string[] = [];
  if (authKind === 'federation') {
    if (authMode !== 'proxy_header') {
      if (rule) changes.push(`rule ${rule.name}`);
      if (profileName.trim() !== DEFAULT_PROFILE) {
        changes.push(`profile ${profileName.trim()}`);
      }
      if (configPath.trim() && configPath.trim() !== DEFAULT_CONFIG_PATH) {
        changes.push(`config file ${configPath.trim()}`);
      }
    }
    if (authMode === 'oidc' && oidcClientId.trim()) {
      changes.push(`client ID ${oidcClientId.trim()}`);
    }
    if (
      authMode === 'workload_file' &&
      assertionFile.trim() !== DEFAULT_ASSERTION_FILE
    ) {
      changes.push(
        `token file ${assertionFile.trim() || DEFAULT_ASSERTION_FILE}`,
      );
    }
  }

  return {
    client,
    selectClient(next: ConnectClientId) {
      setClient(next);
      storeLastTool(next);
      onToolChange(next);
    },
    authKind,
    selectAuth(next: ConnectAuthKind) {
      setPickedAuth(next);
      onAuthChange(next);
    },
    audience,
    setAudience,
    gate,
    error,
    errors,
    input,
    statusPending: status.isPending,
    keysDisabled,
    principals: principals ?? [],
    retryFederation() {
      void issuersQuery.refetch();
      void rulesQuery.refetch();
    },

    origin,
    shownOrigin,
    defaultOrigin,
    defaultOriginSource: status.data?.public_proxy_url?.trim()
      ? 'server'
      : status.data
        ? 'unset'
        : 'unread',
    setOrigin(next: string) {
      setTypedOrigin(next);
      if (validateStaticProxyOrigin(next, 'Public proxy URL') === null) {
        setLastValidOrigin(next.trim());
      }
    },
    commitOrigin() {
      if (typedOrigin === null) return;
      const trimmed = typedOrigin.trim();
      if (!trimmed || trimmed === defaultOrigin) {
        setTypedOrigin(null);
        setLastValidOrigin(null);
      } else {
        setTypedOrigin(trimmed);
      }
    },
    resetOrigin() {
      setTypedOrigin(null);
      setLastValidOrigin(null);
    },

    issuers,
    issuer,
    selectIssuer(next: string) {
      setIssuerId(next);
      setRuleId('');
      setPickedMode(null);
      onIssuerChange(next);
    },
    issuerRules,
    ruleId: rule?.id ?? '',
    setRuleId,
    supportsProxyHeader,
    authMode,
    setAuthMode: setPickedMode,
    profileName,
    setProfileName,
    configPath,
    setConfigPath,
    cfAppUrl,
    setCfAppUrl(next: string) {
      if (accessIssuerId) {
        setTypedAccessApps((all) => ({ ...all, [accessIssuerId]: next }));
      }
    },
    oidcClientId,
    setOidcClientId,
    assertionFile,
    setAssertionFile,
    changes,
    resetAdvanced() {
      setRuleId('');
      setProfileName(DEFAULT_PROFILE);
      setConfigPath(DEFAULT_CONFIG_PATH);
      setOidcClientId('');
      setAssertionFile(DEFAULT_ASSERTION_FILE);
    },
  };
}
