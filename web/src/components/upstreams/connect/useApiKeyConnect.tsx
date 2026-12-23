// Engine and screens behind the connect dialog's API-key path. The operator's
// asset is the key, so it is asked for first and classified; only what the
// classification requires is asked next:
//
//   Key → (Workspace, org-scoped keys only) → Finish
//
// "Don't have a key?" inserts a Guide step before Key. The same machine runs
// in `replace` mode from an upstream's Access section, where the Kind step and the
// name are skipped and saving replaces the stored key (and workspace).

import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { RadioGroup } from '@ui-sdk/react/radio';
import { KeyRound, Layers } from 'lucide-react';
import {
  type ClipboardEvent,
  type ReactNode,
  useEffect,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  type PreflightRequest,
  type PreflightResponse,
  REMEDIATION_CODES,
  type RemediationCode,
  type Upstream,
} from '../../../lib/api';
import {
  defaultEndpointFor,
  isDefaultProviderEndpoint,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import {
  useCreateUpstream,
  useInstallUpstreamApiKey,
  usePreflightApiKey,
} from '../../../lib/queries';
import { DetailFact, DetailFacts } from '../../ui/DetailPane';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  StatusBadge,
} from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import {
  CONSOLE_KEYS_URL,
  isAnthropicBaseUrl,
  KEY_TYPE_LABEL,
  shortWorkspaceId,
  usageFixLine,
} from './apiKeyCopy';
import { parseApiKeyPaste } from './parseApiKeyPaste';
import {
  ANCHOR_CLASS,
  ConsoleLink,
  CustomEndpointDisclosure,
  KindOption,
  QUIET_LINK_CLASS,
  StepHeading,
  SuccessHeader,
  WorkspaceIdHelp,
} from './parts';
import { errorMessage } from './useOAuthConnectSession';

type ApiKeyStep = 'guide' | 'key' | 'workspace' | 'finish';
type GuideTier = 'full' | 'one';

/**
 * Why the Key step cannot move on: the §5 remediation codes the Key step
 * owns, each mapping to one row of the branch table.
 */
type KeyProblem = Extract<
  RemediationCode,
  | 'key_admin'
  | 'key_enterprise_scoped'
  | 'key_oat'
  | 'key_invalid'
  | 'key_forbidden'
  | 'probe_unreachable'
>;
const KEY_PROBLEMS: readonly KeyProblem[] = [
  'key_admin',
  'key_enterprise_scoped',
  'key_oat',
  'key_invalid',
  'key_forbidden',
  'probe_unreachable',
];

const PENDING_INPUT_CLASS =
  'disabled:cursor-not-allowed disabled:border-subtle disabled:text-text-faint';

/** Rejections whose fix is a new Console key: their notice opens the Guide. */
const GUIDE_PROBLEMS: readonly KeyProblem[] = [
  'key_admin',
  'key_enterprise_scoped',
  'key_invalid',
];

const STEP_META: Record<ApiKeyStep, { title: string; hint: string }> = {
  guide: { title: 'Create the key', hint: 'In Anthropic Console' },
  key: { title: 'Key', hint: 'Paste and check' },
  workspace: { title: 'Workspace', hint: 'Where requests bill' },
  finish: { title: 'Name & save', hint: 'Confirm what it can do' },
};

function problemOf(res: PreflightResponse): KeyProblem | null {
  if (res.verdict === 'ok' || res.verdict === 'needs_workspace') return null;
  const codes = new Set(res.remediation.map((r) => r.code));
  const known = KEY_PROBLEMS.find((code) => codes.has(code));
  if (known) return known;
  return res.verdict === 'unreachable' ? 'probe_unreachable' : 'key_invalid';
}

function isRemediationCode(code: string | null): code is RemediationCode {
  return (
    code !== null && (REMEDIATION_CODES as readonly string[]).includes(code)
  );
}

/**
 * The server's reason when it refused the key's characters or length
 * (`invalid_input` on `api_key_value`): the Key field's error, not a
 * request failure, and retrying the same value can never succeed.
 */
function keyInputReason(error: unknown): string | null {
  if (!(error instanceof ApiError) || error.code !== 'invalid_input') {
    return null;
  }
  const { body } = error;
  const field =
    body && typeof body === 'object' && 'field' in body ? body.field : null;
  return field === 'api_key_value' ? error.message : null;
}

/** A save the server refused for a reason no step owns. */
function saveErrorMessage(error: unknown): string {
  if (isStaleRevision(error)) return STALE_EDITOR_MESSAGE;
  return `Couldn't save: ${errorMessage(error)}`;
}

export interface ApiKeyConnect {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
}

export function useApiKeyConnect({
  replace,
  provider: createProvider = 'anthropic',
  onCancel,
  onBackToKind,
  onSignInInstead,
  onDone,
}: {
  /** Replace mode: the upstream whose key is being replaced. */
  replace: Upstream | null;
  /** Create mode: provider selected before entering the API-key flow. */
  provider?: ProviderFamily;
  onCancel: () => void;
  /** Create mode: Back from the first API-key step. */
  onBackToKind?: () => void;
  /** Create mode: an OAuth token was pasted; switch to Claude sign-in. */
  onSignInInstead?: () => void;
  onDone: (upstream: Upstream) => void;
}): ApiKeyConnect {
  const preflight = usePreflightApiKey();
  const createUpstream = useCreateUpstream();
  const installKey = useInstallUpstreamApiKey();
  const createdShell = useRef<Upstream | null>(null);
  // Replace mode: the upstream as the dialog opened on it. The draft is built
  // from this snapshot and saved against its revision, so a poll that brings
  // in another admin's newer save makes Save a stale_revision refusal
  // instead of overwriting that save with this older draft.
  const [opened] = useState(replace);
  const provider = opened ? providerOf(opened.kind) : createProvider;
  const kind = `${provider}_api_key` as const;
  const previousKind = useRef(kind);
  const [step, setStep] = useState<ApiKeyStep>('key');
  const [guideVisited, setGuideVisited] = useState(false);
  const [guideTier, setGuideTier] = useState<GuideTier>('full');
  const [keyValue, setKeyValue] = useState('');
  const [baseUrl, setBaseUrl] = useState(
    replace?.base_url ?? defaultEndpointFor(kind),
  );
  /** Result of checking the key alone (no workspace header). */
  const [checked, setChecked] = useState<PreflightResponse | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);
  /** The server refused the key's characters (`invalid_input`). */
  const [keyFieldError, setKeyFieldError] = useState<string | null>(null);
  /** A save refusal no step owns (stale revision, 5xx without a code). */
  const [saveError, setSaveError] = useState<string | null>(null);
  const [workspaceId, setWorkspaceId] = useState('');
  const [workspaceCheck, setWorkspaceCheck] =
    useState<PreflightResponse | null>(null);
  const [workspaceFormatError, setWorkspaceFormatError] = useState<
    string | null
  >(null);
  /** What Finish summarizes and Save persists; null when saved unchecked. */
  const [final, setFinal] = useState<PreflightResponse | null>(null);
  const [unverified, setUnverified] = useState(false);
  const [name, setName] = useState('');
  /** Optional provider project provenance; never shared with Anthropic workspace state. */
  const [projectId, setProjectId] = useState(
    () => opened?.api_key_access?.project_id ?? '',
  );
  // Base URL is a rare need: hidden behind "Use a custom endpoint".
  const [endpointOpen, setEndpointOpen] = useState(
    () =>
      Boolean(replace?.base_url?.trim()) &&
      !isDefaultProviderEndpoint(kind, replace!.base_url!),
  );
  useEffect(() => {
    if (previousKind.current === kind) return;
    previousKind.current = kind;
    createdShell.current = null;
    setStep('key');
    setGuideVisited(false);
    setKeyValue('');
    setBaseUrl(defaultEndpointFor(kind));
    setChecked(null);
    setRequestError(null);
    setKeyFieldError(null);
    setSaveError(null);
    setWorkspaceId('');
    setWorkspaceCheck(null);
    setWorkspaceFormatError(null);
    setFinal(null);
    setUnverified(false);
    setName('');
    setProjectId('');
    setEndpointOpen(false);
  }, [kind]);

  const parsed = parseApiKeyPaste(keyValue);
  const defaultEndpoint = defaultEndpointFor(kind);
  const isDefaultEndpoint = isDefaultProviderEndpoint(kind, baseUrl);
  const endpointError =
    endpointOpen && baseUrl.trim() === ''
      ? 'Enter a custom endpoint before checking the key.'
      : null;
  const anthropicHost = provider === 'anthropic' && isAnthropicBaseUrl(baseUrl);
  // Client mirror of the server's prefix gate, only for Anthropic.
  const gate = anthropicHost && parsed.kind === 'key' ? parsed.gate : null;
  const problem: KeyProblem | null =
    gate ?? (checked ? problemOf(checked) : null);
  const saving = createUpstream.isPending || installKey.isPending;
  const busy = preflight.isPending || saving;
  const isReplace = replace !== null;
  /** The key itself is wrong; a fresh key (the Guide) is the fix. */
  const keyRejected =
    !requestError && problem !== null && GUIDE_PROBLEMS.includes(problem);
  const openGuide = () => {
    setGuideVisited(true);
    setStep('guide');
  };
  const workspaceList =
    checked?.workspace_list === 'ok' ? (checked.workspaces ?? []) : null;
  const workspaceNotFound =
    workspaceCheck?.remediation.some((r) => r.code === 'workspace_not_found') ??
    false;
  /** A key-level failure of the probe that carried the chosen workspace. */
  const workspaceProblem =
    workspaceCheck && !workspaceNotFound ? problemOf(workspaceCheck) : null;
  /** Replace mode: the workspace the upstream sends today, if any. */
  const currentWorkspace =
    opened?.api_key_access?.workspace.mode === 'selected'
      ? (opened.api_key_access.workspace.id ?? null)
      : null;
  /**
   * The Workspace step's starting choice: the upstream's current workspace
   * when the new key can use it, else none — never the list's first item.
   */
  const startingWorkspace = (res: PreflightResponse) =>
    currentWorkspace !== null &&
    (res.workspace_list !== 'ok' ||
      (res.workspaces ?? []).some((w) => w.id === currentWorkspace))
      ? currentWorkspace
      : '';

  const steps: ApiKeyStep[] = [
    ...(guideVisited ? (['guide'] as const) : []),
    'key',
    ...(checked?.verdict === 'needs_workspace' ||
    final?.workspace.mode === 'selected'
      ? (['workspace'] as const)
      : []),
    'finish',
  ];

  const keyBody = (literal?: string): PreflightRequest | null => {
    const key = literal ?? (parsed.kind === 'key' ? parsed.key : null);
    if (!key || endpointError) return null;
    return {
      ...(provider !== 'anthropic' ? { kind } : {}),
      api_key_value: key,
      ...(!isDefaultEndpoint ? { base_url: baseUrl.trim() } : {}),
    };
  };

  const resetCheck = () => {
    setChecked(null);
    setRequestError(null);
    setKeyFieldError(null);
    setSaveError(null);
    setFinal(null);
    setUnverified(false);
    setWorkspaceCheck(null);
  };

  /** A preflight that failed as a request: the key field or the notice. */
  const failRequest = (error: unknown) => {
    const reason = keyInputReason(error);
    if (reason !== null) {
      setKeyFieldError(reason);
      setStep('key');
    } else {
      setRequestError(errorMessage(error));
    }
  };

  const finishWith = (res: PreflightResponse | null, unchecked: boolean) => {
    setFinal(res);
    setUnverified(unchecked);
    setSaveError(null);
    if (!isReplace && name.trim() === '') {
      setName(
        res?.workspace.name
          ? `${res.workspace.name} API key`
          : `${PROVIDER_LABELS[provider]} API key`,
      );
    }
    setStep('finish');
  };

  const checkKey = async (literal?: string) => {
    const body = keyBody(literal);
    if (!body || preflight.isPending) return;
    setRequestError(null);
    setKeyFieldError(null);
    try {
      const res = await preflight.mutateAsync(body);
      setChecked(res);
      if (res.verdict === 'ok') {
        finishWith(res, false);
      } else if (res.verdict === 'needs_workspace') {
        setWorkspaceId(startingWorkspace(res));
        setWorkspaceCheck(null);
        setWorkspaceFormatError(null);
        setStep('workspace');
      }
    } catch (error) {
      failRequest(error);
    }
  };

  // Re-asks with the key alone: a raised role turns manual entry into a list.
  // A key-level failure (revoked key, outage) is dispatched like Continue's.
  const recheckWorkspaces = async () => {
    const body = keyBody();
    if (!body || preflight.isPending) return;
    setRequestError(null);
    try {
      const res = await preflight.mutateAsync(body);
      if (res.verdict === 'needs_workspace') {
        setChecked(res);
        setWorkspaceCheck(null);
        if (workspaceId.trim() === '') {
          setWorkspaceId(startingWorkspace(res));
        }
      } else if (res.verdict === 'ok') {
        setChecked(res);
        finishWith(res, false);
      } else {
        // Keep the Workspace step and the draft; the problem renders here.
        setWorkspaceCheck(res);
      }
    } catch (error) {
      failRequest(error);
    }
  };

  const continueWithWorkspace = async () => {
    const id = workspaceId.trim();
    if (!id.startsWith('wrkspc_')) {
      setWorkspaceFormatError('Workspace IDs start with wrkspc_.');
      return;
    }
    const body = keyBody();
    if (!body || preflight.isPending) return;
    setRequestError(null);
    try {
      const res = await preflight.mutateAsync({ ...body, workspace_id: id });
      if (res.remediation.some((r) => r.code === 'workspace_id_malformed')) {
        setWorkspaceFormatError('Workspace IDs start with wrkspc_.');
        setWorkspaceCheck(null);
        return;
      }
      setWorkspaceCheck(res);
      if (res.verdict === 'ok') finishWith(res, false);
    } catch (error) {
      failRequest(error);
    }
  };

  // Saving unchecked from the Workspace step keeps the chosen workspace.
  const finishUnverifiedWithWorkspace = (base: PreflightResponse) => {
    const id = workspaceId.trim();
    finishWith(
      {
        ...base,
        inference: 'unverified',
        workspace: {
          mode: 'selected',
          id,
          name: workspaceList?.find((w) => w.id === id)?.name,
        },
      },
      true,
    );
  };

  const save = async () => {
    if (parsed.kind !== 'key' || saving) return;
    const workspace =
      final?.workspace.mode === 'selected'
        ? (final.workspace.id ?? null)
        : null;
    setSaveError(null);
    try {
      let upstream = opened ?? createdShell.current;
      if (!upstream) {
        upstream = await createUpstream.mutateAsync({
          name: name.trim(),
          kind,
          ...((provider === 'openai' || provider === 'gemini') &&
          projectId.trim()
            ? { project_id: projectId.trim() }
            : {}),
        });
        createdShell.current = upstream;
      }
      const updated = await installKey.mutateAsync({
        id: upstream.id,
        spec_revision: upstream.spec_revision,
        body: {
          api_key_value: parsed.key,
          ...(!opened && !isDefaultEndpoint
            ? { base_url: baseUrl.trim() }
            : {}),
          ...(provider === 'anthropic'
            ? workspace
              ? { workspace_id: workspace }
              : { clear_workspace_id: true }
            : {}),
          skip_preflight: unverified || undefined,
        },
      });
      toast.success(
        opened ? `Key replaced on ${updated.name}` : `${updated.name} added`,
      );
      onDone(updated);
    } catch (error) {
      // Both save mutations are `inlineError`: exactly one surface. A §5
      // code from the server's re-probe sends the operator to the step that
      // owns its fix; anything else is one alert on this step.
      const keyReason = keyInputReason(error);
      if (keyReason !== null) {
        setKeyFieldError(keyReason);
        setFinal(null);
        setUnverified(false);
        setStep('key');
        return;
      }
      const code =
        error instanceof ApiError && isRemediationCode(error.code)
          ? error.code
          : null;
      const base = checked ?? final;
      if (!code || !base) {
        setSaveError(saveErrorMessage(error));
        return;
      }
      if (
        code === 'workspace_required' ||
        code === 'workspace_not_found' ||
        code === 'workspace_id_malformed'
      ) {
        setChecked({
          ...base,
          verdict: 'needs_workspace',
          workspace: { mode: 'required' },
        });
        setWorkspaceFormatError(
          code === 'workspace_id_malformed'
            ? 'Workspace IDs start with wrkspc_.'
            : null,
        );
        setWorkspaceCheck(
          code === 'workspace_not_found'
            ? { ...base, verdict: 'needs_workspace', remediation: [{ code }] }
            : null,
        );
        setFinal(null);
        setUnverified(false);
        setStep('workspace');
      } else if (
        final?.workspace.mode === 'selected' &&
        final.workspace.id &&
        (code === 'key_forbidden' || code === 'probe_unreachable')
      ) {
        // The key itself is fine; keep the checked workspace so Save anyway /
        // Save without checking (finishUnverifiedWithWorkspace) still sends it.
        setWorkspaceId(final.workspace.id);
        setWorkspaceFormatError(null);
        setWorkspaceCheck({
          ...final,
          verdict: code === 'key_forbidden' ? 'rejected' : 'unreachable',
          remediation: [{ code }],
        });
        setFinal(null);
        setUnverified(false);
        setStep('workspace');
      } else if ((KEY_PROBLEMS as readonly string[]).includes(code)) {
        setChecked({
          ...base,
          verdict: code === 'probe_unreachable' ? 'unreachable' : 'rejected',
          remediation: [{ code }],
        });
        setWorkspaceCheck(null);
        setFinal(null);
        setUnverified(false);
        setStep('key');
      } else {
        setSaveError(saveErrorMessage(error));
      }
    }
  };

  const cancelButton = (
    <Button disabled={busy} onClick={onCancel}>
      Cancel
    </Button>
  );
  const backButton = (onClick: () => void) => (
    <Button className="mr-auto" disabled={busy} onClick={onClick}>
      Back
    </Button>
  );
  const backFromKey = onBackToKind ? backButton(onBackToKind) : null;

  // ─── Footer ────────────────────────────────────────────────────────────────
  let footer: ReactNode;
  if (step === 'guide') {
    footer = (
      <>
        {backFromKey}
        {cancelButton}
        <Button variant="ghost" onClick={() => setStep('key')}>
          Paste a key instead
        </Button>
        <Button
          variant="primary"
          onClick={() => {
            // A known-bad key would bring the same notice straight back.
            if (keyRejected) {
              setKeyValue('');
              resetCheck();
            }
            setStep('key');
          }}
        >
          I created it — continue
        </Button>
      </>
    );
  } else if (step === 'key') {
    if (problem === 'key_oat' && onSignInInstead) {
      footer = (
        <>
          {backFromKey}
          {cancelButton}
          <Button variant="primary" onClick={onSignInInstead}>
            Sign in with Claude instead
          </Button>
        </>
      );
    } else if (problem === 'probe_unreachable') {
      footer = (
        <>
          {backFromKey}
          {cancelButton}
          <Button
            variant="ghost"
            disabled={busy}
            onClick={() => finishWith(null, true)}
          >
            Save without checking
          </Button>
          <Button
            variant="primary"
            loading={preflight.isPending}
            onClick={() => void checkKey()}
          >
            {preflight.isPending ? 'Checking…' : 'Try again'}
          </Button>
        </>
      );
    } else {
      footer = (
        <>
          {backFromKey}
          {cancelButton}
          {problem === 'key_forbidden' && checked ? (
            <Button
              disabled={busy}
              onClick={() =>
                finishWith({ ...checked, inference: 'unverified' }, true)
              }
            >
              {provider === 'anthropic'
                ? 'Save anyway'
                : 'Save without checking'}
            </Button>
          ) : null}
          <Button
            variant="primary"
            loading={preflight.isPending}
            disabled={
              gate !== null || keyBody() === null || problem === 'key_oat'
            }
            onClick={() => void checkKey()}
          >
            {preflight.isPending ? 'Checking…' : 'Check key'}
          </Button>
        </>
      );
    }
  } else if (step === 'workspace') {
    const saveUnverifiedLabel =
      workspaceProblem === 'key_forbidden'
        ? 'Save anyway'
        : workspaceProblem === 'probe_unreachable'
          ? 'Save without checking'
          : null;
    footer = (
      <>
        {backButton(() => setStep('key'))}
        {cancelButton}
        {workspaceList === null ? (
          <Button
            variant="ghost"
            disabled={busy}
            onClick={() => void recheckWorkspaces()}
          >
            Re-check
          </Button>
        ) : null}
        {saveUnverifiedLabel && workspaceCheck && workspaceId.trim() !== '' ? (
          <Button
            variant="ghost"
            disabled={busy}
            onClick={() => finishUnverifiedWithWorkspace(workspaceCheck)}
          >
            {saveUnverifiedLabel}
          </Button>
        ) : null}
        <Button
          variant="primary"
          loading={preflight.isPending}
          disabled={workspaceId.trim() === ''}
          onClick={() => void continueWithWorkspace()}
        >
          {preflight.isPending
            ? 'Checking…'
            : workspaceProblem === 'probe_unreachable'
              ? 'Try again'
              : 'Continue'}
        </Button>
      </>
    );
  } else {
    footer = (
      <>
        {backButton(() =>
          setStep(final?.workspace.mode === 'selected' ? 'workspace' : 'key'),
        )}
        {cancelButton}
        <Button
          variant="primary"
          data-testid="upstream-connect-submit"
          loading={saving}
          disabled={!isReplace && name.trim() === ''}
          onClick={() => void save()}
        >
          {isReplace
            ? saving
              ? 'Saving…'
              : opened?.credential_mode === 'wif'
                ? 'Switch to API key'
                : 'Save key'
            : saving
              ? 'Adding…'
              : 'Add upstream'}
        </Button>
      </>
    );
  }

  // ─── Bodies ────────────────────────────────────────────────────────────────
  let body: ReactNode;
  if (step === 'guide') {
    body = <GuideStep tier={guideTier} onTierChange={setGuideTier} />;
  } else if (step === 'key') {
    const keyError =
      problem === 'key_admin'
        ? "This is an Admin key — it manages the org and can't call models."
        : problem === 'key_enterprise_scoped'
          ? "This is an Enterprise management key — it can't call models."
          : problem === 'key_invalid'
            ? provider === 'anthropic'
              ? anthropicHost
                ? "Anthropic rejected this key — check for a typo, or it's expired or deleted."
                : 'Your endpoint rejected this key.'
              : `${PROVIDER_LABELS[provider]} rejected this key — check the key or endpoint.`
            : problem === 'key_oat'
              ? 'That is an OAuth token, not an API key — it expires and cc-lb cannot refresh it.'
              : (keyFieldError ??
                (parsed.kind === 'invalid' ? parsed.reason : undefined));
    const onKeyPaste = (e: ClipboardEvent<HTMLInputElement>) => {
      const text = e.clipboardData.getData('text');
      if (!text) return;
      e.preventDefault();
      const next = parseApiKeyPaste(text);
      setKeyValue(next.kind === 'key' ? next.key : text.trim());
      resetCheck();
      // A clean paste checks itself; gated prefixes stop at their notice.
      if (next.kind === 'key' && (next.gate === null || !anthropicHost)) {
        void checkKey(next.key);
      }
    };
    body = (
      <div className="flex flex-col gap-3">
        <StepHeading
          title={
            isReplace
              ? 'Paste the new key'
              : `Paste your ${PROVIDER_LABELS[provider]} key`
          }
          subtitle={`cc-lb checks the ${PROVIDER_LABELS[provider]} key before anything is saved.`}
        />
        <p className="text-body-sm text-text-muted">
          Requests and checks use{' '}
          <span className="font-mono text-data">
            {baseUrl || defaultEndpoint}
          </span>
          .
        </p>
        <Field
          label="API key"
          hint={
            provider === 'anthropic'
              ? 'Starts with sk-ant-'
              : 'Use the key issued by this provider.'
          }
          error={keyError}
          required
        >
          {/* Read-only, not disabled, while a check runs: disabling the
              focused field would drop keyboard focus to <body>. */}
          <Input
            type="password"
            className={cx(INPUT_CLASS, 'font-mono aria-busy:cursor-progress')}
            value={keyValue}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            placeholder={
              provider === 'anthropic' ? 'sk-ant-…' : 'Paste the provider key'
            }
            readOnly={busy}
            aria-busy={busy || undefined}
            onPaste={(e) => {
              if (busy) e.preventDefault();
              else onKeyPaste(e);
            }}
            onChange={(e) => {
              setKeyValue(e.target.value);
              resetCheck();
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && gate === null && !busy) void checkKey();
            }}
          />
        </Field>
        {/* Key-help slot: one help affordance. A rejection notice carries
            the Guide action itself, so the quiet link steps aside. */}
        {provider === 'anthropic' &&
          (keyRejected ? null : (
            <SdkButton
              type="button"
              className={cx(QUIET_LINK_CLASS, '-mt-1')}
              disabled={busy}
              onClick={openGuide}
            >
              Don't have a key?
            </SdkButton>
          ))}
        {endpointError ? (
          <Notice tone="warning" role="alert">
            {endpointError}
          </Notice>
        ) : null}
        <KeyProblemNotice
          provider={provider}
          problem={problem}
          detail={checked?.detail}
          customEndpoint={!isDefaultEndpoint}
          requestError={requestError}
          onRetry={() => void checkKey()}
          onOpenGuide={provider === 'anthropic' ? openGuide : undefined}
          busy={busy}
        />
        {isReplace ? null : (
          <CustomEndpointDisclosure
            open={endpointOpen}
            value={baseUrl}
            busy={busy}
            hint={`Requests and checks go here instead of ${PROVIDER_LABELS[provider]}.`}
            onOpen={() => {
              setBaseUrl('');
              resetCheck();
              setEndpointOpen(true);
            }}
            onChange={(next) => {
              setBaseUrl(next);
              resetCheck();
            }}
            onUseDefault={() => {
              setBaseUrl(defaultEndpoint);
              resetCheck();
              setEndpointOpen(false);
            }}
          />
        )}
      </div>
    );
  } else if (step === 'workspace') {
    const notFound = workspaceNotFound
      ? `This key can't see workspace ${workspaceId.trim()} — check the id, or the key's account lacks access.`
      : undefined;
    body = (
      <div className="flex flex-col gap-3">
        <StepHeading
          title="Pick a workspace"
          subtitle={
            workspaceList
              ? 'This key can act in several workspaces — choose the one it bills.'
              : 'This key can act in several workspaces — paste the one it bills.'
          }
        />
        {workspaceList ? (
          <div className="flex flex-col gap-1">
            <span className="text-label text-text-muted">Workspace</span>
            <Select
              aria-label="Workspace"
              className="w-full"
              value={workspaceId}
              aria-invalid={workspaceNotFound}
              disabled={busy}
              options={workspaceList.map((w) => ({
                value: w.id,
                label: w.name,
                hint: (
                  <span className="font-mono text-data">
                    {shortWorkspaceId(w.id)}
                  </span>
                ),
              }))}
              onChange={(value) => {
                setWorkspaceId(value);
                setWorkspaceCheck(null);
              }}
            />
            <span className="text-caption text-text-faint">
              You can change this later in Access.
            </span>
          </div>
        ) : (
          <>
            <Field
              label="Workspace ID"
              error={workspaceFormatError ?? undefined}
              required
            >
              <Input
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS, 'font-mono')}
                value={workspaceId}
                autoFocus
                spellCheck={false}
                placeholder="wrkspc_…"
                // A 404 is announced once, by the warning below.
                aria-invalid={workspaceNotFound || undefined}
                disabled={busy}
                onChange={(e) => {
                  setWorkspaceId(e.target.value);
                  setWorkspaceFormatError(null);
                  setWorkspaceCheck(null);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') void continueWithWorkspace();
                }}
              />
            </Field>
            <WorkspaceIdHelp list={checked?.workspace_list ?? 'denied'} />
          </>
        )}
        {notFound ? (
          <Notice tone="warning" role="alert">
            {notFound}
          </Notice>
        ) : null}
        {workspaceProblem === 'key_invalid' ? (
          // The key itself failed since the Key step: say so, then the fix.
          <Notice tone="danger" role="alert">
            {anthropicHost
              ? "Anthropic rejected this key — check for a typo, or it's expired or deleted."
              : 'Your endpoint rejected this key.'}{' '}
            Back → paste a fresh key.
          </Notice>
        ) : null}
        <KeyProblemNotice
          provider={provider}
          problem={workspaceProblem === 'key_invalid' ? null : workspaceProblem}
          detail={workspaceCheck?.detail}
          customEndpoint={!anthropicHost}
          checks="workspace"
          requestError={requestError}
          onRetry={() => void continueWithWorkspace()}
        />
      </div>
    );
  } else {
    body = (
      <FinishStep
        provider={provider}
        projectId={projectId}
        onProjectIdChange={setProjectId}
        final={final}
        unverified={unverified}
        inferenceDenied={
          problem === 'key_forbidden' || workspaceProblem === 'key_forbidden'
        }
        name={isReplace ? null : name}
        onNameChange={setName}
        disabled={saving || createdShell.current !== null}
        saveError={saveError}
        onSubmit={() => void save()}
      />
    );
  }

  return {
    rail: steps.map((s) =>
      s === 'finish' && isReplace
        ? { title: 'Save', hint: 'Confirm what it can do' }
        : STEP_META[s],
    ),
    activeIndex: Math.max(0, steps.indexOf(step)),
    body,
    footer,
    busy,
  };
}

/**
 * The one announced surface of a check that didn't pass (D-UX2): every
 * branch is a `role="alert"` Notice, while the Key field error stays
 * `aria-invalid` + `aria-describedby` so nothing is announced twice.
 */
function KeyProblemNotice({
  provider,
  problem,
  detail = null,
  customEndpoint = false,
  checks = 'key',
  requestError,
  onRetry,
  onOpenGuide,
  busy = false,
}: {
  provider: ProviderFamily;
  problem: KeyProblem | null;
  detail?: string | null;
  /** The key went to a proxy: Console's create-key guide doesn't apply. */
  customEndpoint?: boolean;
  /** What `Try again` re-checks: the key alone, or it with the workspace. */
  checks?: 'key' | 'workspace';
  requestError: string | null;
  onRetry: () => void;
  /** Key step only: rejections send the operator to the in-dialog Guide. */
  onOpenGuide?: () => void;
  busy?: boolean;
}) {
  const guideAction = onOpenGuide ? (
    <>
      {' '}
      <SdkButton
        type="button"
        className={ANCHOR_CLASS}
        disabled={busy}
        onClick={onOpenGuide}
      >
        How to create a key
      </SdkButton>
    </>
  ) : null;
  if (requestError) {
    return (
      <Notice
        tone="danger"
        role="alert"
        action={
          <Button size="sm" onClick={onRetry}>
            Try again
          </Button>
        }
      >
        cc-lb couldn't check the key: {requestError}
      </Notice>
    );
  }
  switch (problem) {
    case 'key_admin':
      return (
        <Notice role="alert">
          Use a standard API key → get inference.
          {guideAction}
        </Notice>
      );
    case 'key_enterprise_scoped':
      return (
        <Notice role="alert">
          Use a Console API key → paste it here.
          {guideAction}
        </Notice>
      );
    case 'key_invalid':
      return provider === 'anthropic' ? (
        customEndpoint ? (
          <Notice role="alert">Check the key and Base URL → Check key.</Notice>
        ) : (
          <Notice role="alert">
            Paste it again or create a fresh key.
            {guideAction}
          </Notice>
        )
      ) : (
        <Notice role="alert">
          {PROVIDER_LABELS[provider]} rejected this key. Check the key or
          endpoint, then try again.
          {detail ? (
            <span className="mt-0.5 block text-caption text-text-faint">
              {detail}
            </span>
          ) : null}
        </Notice>
      );
    case 'key_oat':
      return (
        <Notice role="alert">
          Sign in with Claude → get a managed session.
          <span className="mt-0.5 block text-caption text-text-faint">
            Workload identity federation tokens won't work either.
          </span>
        </Notice>
      );
    case 'key_forbidden':
      return (
        <Notice tone="warning" role="alert">
          {provider === 'anthropic'
            ? "Valid key, but Anthropic won't let it count tokens. Save anyway → add it unverified."
            : `Valid ${PROVIDER_LABELS[provider]} key, but the provider denied the check. Save without checking → add it unverified.`}
          {detail ? (
            <span className="mt-0.5 block text-caption text-text-faint">
              {detail}
            </span>
          ) : null}
        </Notice>
      );
    case 'probe_unreachable':
      return (
        <Notice tone="warning" role="alert">
          {customEndpoint
            ? "Couldn't reach your endpoint."
            : `Couldn't reach ${PROVIDER_LABELS[provider]}.`}{' '}
          Try again → check the {checks}.
          {detail ? (
            <span className="mt-0.5 block text-caption text-text-faint">
              {detail}
            </span>
          ) : null}
        </Notice>
      );
    default:
      return null;
  }
}

function GuideStep({
  tier,
  onTierChange,
}: {
  tier: GuideTier;
  onTierChange: (tier: GuideTier) => void;
}) {
  return (
    <div className="flex flex-col gap-4">
      <StepHeading
        title="Create the key"
        subtitle="A few picks in Anthropic Console → paste it back here."
      />
      <RadioGroup<GuideTier>
        name="key-coverage"
        value={tier}
        onValueChange={(value) => {
          if (value !== null) onTierChange(value);
        }}
        className="flex flex-col gap-2"
      >
        <KindOption
          value="full"
          selected={tier === 'full'}
          icon={<Layers className="w-4 h-4" strokeWidth={1.75} />}
          title="Full access"
          badge="Recommended"
          description="All workspaces + an admin-linked account → reported usage, workspace switching."
          onActivate={() => onTierChange('full')}
        />
        <KindOption
          value="one"
          selected={tier === 'one'}
          icon={<KeyRound className="w-4 h-4" strokeWidth={1.75} />}
          title="One workspace"
          description="Bound at creation → inference only, usage stays an estimate."
          onActivate={() => onTierChange('one')}
        />
      </RadioGroup>
      <ol className="flex list-decimal flex-col gap-2 pl-5 text-body-sm text-text marker:text-text-faint">
        <li>
          <ConsoleLink href={CONSOLE_KEYS_URL}>
            Open the API keys page
          </ConsoleLink>{' '}
          → Create key
        </li>
        {tier === 'full' ? (
          <>
            <li>
              Linked account → a service account with the{' '}
              <span className="font-semibold">Admin</span> role
              <span className="block text-caption text-text-faint">
                The safe pick — the minimum role isn't documented.
              </span>
            </li>
            <li>
              Workspace → <span className="font-semibold">All workspaces</span>
              <span className="block text-caption text-text-faint">
                This unlocks usage reports and workspace switching.
              </span>
            </li>
            <li>
              Expiration → your org's policy
              <span className="block text-caption text-text-faint">
                Some orgs cap key lifetime.
              </span>
            </li>
          </>
        ) : (
          <>
            <li>
              Workspace → the one requests should bill
              <span className="block text-caption text-text-faint">
                Any single workspace; usage stays an estimate for this key.
              </span>
            </li>
            <li>Linked account → you or a service account</li>
          </>
        )}
        <li>Copy the key → paste it on the next step</li>
      </ol>
      <Notice>
        Org policies can hide options — if a pick is missing, the key still
        pastes fine; cc-lb tells you what it can do.
      </Notice>
    </div>
  );
}

function FinishStep({
  provider,
  projectId,
  onProjectIdChange,
  final,
  unverified,
  inferenceDenied,
  name,
  onNameChange,
  disabled,
  saveError,
  onSubmit,
}: {
  provider: ProviderFamily;
  projectId: string;
  onProjectIdChange: (value: string) => void;
  final: PreflightResponse | null;
  unverified: boolean;
  inferenceDenied: boolean;
  /** `null` in replace mode: the upstream keeps its name. */
  name: string | null;
  onNameChange: (name: string) => void;
  disabled: boolean;
  /** The server refused the save for a reason no step owns. */
  saveError: string | null;
  onSubmit: () => void;
}) {
  const ws = final?.workspace;
  const usageOk = final?.usage_report === 'ok';
  const replacing = name === null;
  if (provider !== 'anthropic') {
    const label = PROVIDER_LABELS[provider];
    const subscriptionOnly = final?.inference === 'subscription_only';
    const showUnverified =
      unverified ||
      (final !== null && final.inference !== 'ok' && !subscriptionOnly);
    return (
      <div className="flex flex-col gap-4">
        {showUnverified ? (
          <StepHeading
            title="Key not verified"
            subtitle="The upstream remains unverified until a provider check passes."
          />
        ) : (
          <SuccessHeader
            title={`${label} key verified`}
            subtitle={
              replacing
                ? 'Check the summary, then save the key.'
                : 'Check the summary, then name the upstream.'
            }
          />
        )}
        {showUnverified && final?.detail ? (
          <Notice tone="warning" role="alert">
            {final.detail}
          </Notice>
        ) : null}
        {subscriptionOnly && !unverified ? (
          <Notice tone="warning" title="Subscription key">
            Meta accepts this key from Muse Code only. For other clients, use a
            pay-as-you-go Meta Model API key.
          </Notice>
        ) : null}
        <div className="well @container p-3">
          <DetailFacts>
            <DetailFact label="Provider">{label}</DetailFact>
            <DetailFact label="Inference">
              {final?.inference === 'ok' ? (
                <StatusBadge tone="ok" label="Key accepted" />
              ) : subscriptionOnly && !unverified ? (
                <StatusBadge tone="warn" label="Muse Code only" />
              ) : (
                <StatusBadge tone="warn" label="Key not verified" />
              )}
            </DetailFact>
            <DetailFact label="Endpoint">
              <span className="break-all font-mono text-data">
                {final ? 'Provider-native check' : 'Not checked'}
              </span>
            </DetailFact>
            {provider === 'openai' || provider === 'gemini' ? (
              <DetailFact label="Project">
                <span className="break-all font-mono text-data">
                  {projectId || 'Not configured'}
                </span>
              </DetailFact>
            ) : null}
          </DetailFacts>
        </div>
        {name === null ? null : (
          <Field
            label="Upstream name"
            hint="Only used inside cc-lb — pick something recognizable."
          >
            <Input
              className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
              value={name}
              autoFocus
              disabled={disabled}
              onChange={(e) => onNameChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && name.trim()) onSubmit();
              }}
            />
          </Field>
        )}
        {replacing ||
        (provider !== 'openai' && provider !== 'gemini') ? null : (
          <Field
            label="Project ID"
            hint="Optional provider project provenance. It never authorizes administrator reporting."
          >
            <Input
              className={cx(
                INPUT_CLASS,
                PENDING_INPUT_CLASS,
                'font-mono text-data',
              )}
              value={projectId}
              disabled={disabled}
              onChange={(e) => onProjectIdChange(e.target.value)}
            />
          </Field>
        )}
        {saveError ? (
          <Notice tone="danger" role="alert">
            {saveError}
          </Notice>
        ) : null}
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-4">
      {unverified ? (
        <StepHeading
          title="Key not verified"
          subtitle={
            inferenceDenied
              ? "Anthropic accepted the key but wouldn't let it count tokens. The upstream shows Key not verified until a re-check passes."
              : 'The upstream shows Key not verified until a Re-check passes.'
          }
        />
      ) : (
        <SuccessHeader
          title="Key verified"
          subtitle={
            replacing
              ? 'Check what it can do, then save the key.'
              : 'Check what it can do, then name the upstream.'
          }
        />
      )}
      <div className="well @container p-3">
        <DetailFacts>
          <DetailFact label="Inference">
            {final?.inference === 'ok' ? (
              <StatusBadge tone="ok" label="Key accepted" />
            ) : (
              <StatusBadge tone="warn" label="Key not verified" />
            )}
          </DetailFact>
          <DetailFact
            label="Workspace"
            hint={
              ws?.mode === 'bound' && ws.id ? (
                <span className="font-mono text-data">
                  {shortWorkspaceId(ws.id)}
                </span>
              ) : ws?.mode === 'selected' ? (
                'Change it later in Access'
              ) : undefined
            }
          >
            {ws?.mode === 'bound' ? (
              'Fixed by the key'
            ) : ws?.mode === 'selected' ? (
              (ws.name ?? (
                <span className="font-mono text-data" title={ws.id}>
                  {ws.id ? shortWorkspaceId(ws.id) : null}
                </span>
              ))
            ) : (
              <span className="text-text-muted">Not checked</span>
            )}
          </DetailFact>
          <DetailFact label="Usage">
            {final === null || unverified ? (
              <span className="text-text-muted">Not checked</span>
            ) : usageOk ? (
              'Reported by Anthropic'
            ) : final.usage_report === 'error' ? (
              'Estimates for now'
            ) : (
              'Estimates only'
            )}
          </DetailFact>
          <DetailFact label="Key type">
            {final?.key_type ? KEY_TYPE_LABEL[final.key_type] : 'API key'}
          </DetailFact>
        </DetailFacts>
      </div>
      {final &&
      !unverified &&
      final.remediation.some((r) => r.code === 'non_anthropic_base_url') ? (
        <Notice>
          Org checks (workspaces, usage reporting) need api.anthropic.com —
          usage stays estimated.
        </Notice>
      ) : final && !unverified && final.usage_report === 'error' ? (
        <Notice>
          Anthropic didn't answer the usage check. Re-check in Access → get
          reported usage.
        </Notice>
      ) : final &&
        !unverified &&
        !usageOk &&
        // Replace already is the fix for a bound key: no nudge to do it.
        !(replacing && final.key_class === 'workspace_bound') ? (
        // "Estimates only" is already in the facts above; only the fix here.
        <Notice>{usageFixLine(final.key_class)}</Notice>
      ) : null}
      {name === null ? null : (
        <Field
          label="Upstream name"
          hint="Only used inside cc-lb — pick something recognizable."
        >
          <Input
            className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
            value={name}
            autoFocus
            disabled={disabled}
            onChange={(e) => onNameChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && name.trim()) onSubmit();
            }}
          />
        </Field>
      )}
      {saveError ? (
        <Notice tone="danger" role="alert">
          {saveError}
        </Notice>
      ) : null}
    </div>
  );
}
