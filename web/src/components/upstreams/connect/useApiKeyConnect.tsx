// Engine and screens behind the connect dialog's API-key path. The operator's
// asset is the key, so it is asked for first and classified; only what the
// classification requires is asked next:
//
//   Key → (Workspace, org-scoped keys only) → Finish
//
// "Don't have a key?" inserts a Guide step before Key. The same machine runs
// in `replace` mode from an upstream's Access section, where the Kind step and the
// name are skipped and saving replaces the stored key (and workspace).

import { useQueryClient } from '@tanstack/react-query';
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
  isMissingCredentialError,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import {
  useCreateUpstream,
  useInstallUpstreamApiKey,
  usePreflightApiKey,
} from '../../../lib/queries';
import { Button, cx, Field, INPUT_CLASS, Notice } from '../../ui/primitives';
import { Select } from '../../ui/Select';
import {
  CONSOLE_KEYS_URL,
  isAnthropicBaseUrl,
  KEY_TYPE_LABEL,
  shortWorkspaceId,
  usageFixLine,
} from './apiKeyCopy';
import { parseApiKeyPaste } from './parseApiKeyPaste';
import {
  AddedNote,
  ANCHOR_CLASS,
  ConsoleLink,
  CustomEndpointDisclosure,
  endpointProblem,
  KindOption,
  QUIET_LINK_CLASS,
  SavingNote,
  StepHeading,
  SuccessHeader,
  UnfinishedNote,
  WizardFacts,
  type WizardStep,
  WorkspaceIdHelp,
} from './parts';
import {
  freeName,
  nameConflict,
  saveErrorMessage,
  takenUpstreamNames,
  useSingleFlight,
} from './saving';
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

/** Rejections whose fix is a new Console key: their notice opens the Guide. */
const GUIDE_PROBLEMS: readonly KeyProblem[] = [
  'key_admin',
  'key_enterprise_scoped',
  'key_invalid',
];

// The guide is a detour inside the Key step, not a step of its own.
const STEP_META: Record<Exclude<ApiKeyStep, 'guide'>, WizardStep> = {
  key: { title: 'Key' },
  workspace: { title: 'Workspace' },
  finish: { title: 'Name' },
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

export interface ApiKeyConnect {
  rail: readonly WizardStep[];
  activeIndex: number;
  stepKey: string;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
  /** Something was typed that closing would lose. */
  dirty: boolean;
  attempt: number;
  /** The primary button's action, while it can be pressed. */
  submit: (() => void) | undefined;
  /** Created here, but still without its key. */
  unfinished: Upstream | null;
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
  const queryClient = useQueryClient();
  const once = useSingleFlight();
  const preflight = usePreflightApiKey();
  const createUpstream = useCreateUpstream();
  const installKey = useInstallUpstreamApiKey();
  const [unfinished, setUnfinished] = useState<Upstream | null>(null);
  const [attempt, setAttempt] = useState(0);
  // Replace mode: the upstream as the dialog opened on it. The draft is built
  // from this snapshot and saved against its revision, so a poll that brings
  // in another admin's newer save makes Save a stale_revision refusal
  // instead of overwriting that save with this older draft.
  const [opened] = useState(replace);
  const provider = opened ? providerOf(opened.kind) : createProvider;
  const kind = `${provider}_api_key` as const;
  const previousKind = useRef(kind);
  const [step, setStep] = useState<ApiKeyStep>('key');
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
  const [nameError, setNameError] = useState<string | null>(null);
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
  const [endpointRefused, setEndpointRefused] = useState(false);
  useEffect(() => {
    if (previousKind.current === kind) return;
    previousKind.current = kind;
    setUnfinished(null);
    setStep('key');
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
    setNameError(null);
    setProjectId('');
    setEndpointOpen(false);
    setEndpointRefused(false);
  }, [kind]);

  const parsed = parseApiKeyPaste(keyValue);
  const defaultEndpoint = defaultEndpointFor(kind);
  const isDefaultEndpoint = isDefaultProviderEndpoint(kind, baseUrl);
  // Only a create can edit the endpoint; a stored one is not judged here.
  const endpointWrong =
    replace === null && endpointOpen && endpointProblem(baseUrl) !== null;
  const anthropicHost = provider === 'anthropic' && isAnthropicBaseUrl(baseUrl);
  // Client mirror of the server's prefix gate, only for Anthropic.
  const gate = anthropicHost && parsed.kind === 'key' ? parsed.gate : null;
  const problem: KeyProblem | null =
    gate ?? (checked ? problemOf(checked) : null);
  const saving = createUpstream.isPending || installKey.isPending;
  const busy = preflight.isPending || saving;
  const isReplace = replace !== null;
  const replacesNothing = isMissingCredentialError(
    replace?.status.last_apply_error,
  );
  /** The key itself is wrong; a fresh key (the Guide) is the fix. */
  const keyRejected =
    !requestError && problem !== null && GUIDE_PROBLEMS.includes(problem);
  const openGuide = () => {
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

  const steps: Exclude<ApiKeyStep, 'guide'>[] = [
    'key',
    ...(checked?.verdict === 'needs_workspace' ||
    final?.workspace.mode === 'selected'
      ? (['workspace'] as const)
      : []),
    'finish',
  ];

  const keyBody = (literal?: string): PreflightRequest | null => {
    const key = literal ?? (parsed.kind === 'key' ? parsed.key : null);
    if (!key) return null;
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
      setRequestError(null);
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
        freeName(
          `${res?.workspace.name ?? PROVIDER_LABELS[provider]} API key`,
          takenUpstreamNames(queryClient),
        ),
      );
    }
    setStep('finish');
  };

  const checkKey = async (literal?: string) => {
    const body = keyBody(literal);
    if (!body || preflight.isPending) return;
    if (endpointWrong) {
      setEndpointRefused(true);
      setAttempt((count) => count + 1);
      return;
    }
    setKeyFieldError(null);
    try {
      const res = await preflight.mutateAsync(body);
      // Until then the old failure stays, and with it the pressed Try again.
      setRequestError(null);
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
    try {
      const res = await preflight.mutateAsync(body);
      setRequestError(null);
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
      setAttempt((count) => count + 1);
      return;
    }
    const body = keyBody();
    if (!body || preflight.isPending) return;
    try {
      const res = await preflight.mutateAsync({ ...body, workspace_id: id });
      setRequestError(null);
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
    setNameError(null);
    let upstream = opened ?? unfinished;
    try {
      if (!upstream) {
        upstream = await createUpstream.mutateAsync({
          name: name.trim(),
          kind,
          ...((provider === 'openai' || provider === 'gemini') &&
          projectId.trim()
            ? { project_id: projectId.trim() }
            : {}),
        });
        setUnfinished(upstream);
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
        opened
          ? replacesNothing
            ? `Key added to ${updated.name}`
            : `Key replaced on ${updated.name}`
          : `${updated.name} added`,
      );
      onDone(updated);
    } catch (error) {
      // Both save mutations are `inlineError`: exactly one surface. A §5
      // code from the server's re-probe sends the operator to the step that
      // owns its fix; anything else is one alert on this step.
      const conflict = upstream ? null : nameConflict(error);
      if (conflict !== null) {
        setNameError(conflict);
        return;
      }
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
        // The key itself is fine; keep the checked workspace so Continue
        // without checking (finishUnverifiedWithWorkspace) still sends it.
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
  // An upstream that waits for its key keeps its provider and method.
  const backFromKey =
    onBackToKind && !unfinished ? backButton(onBackToKind) : null;

  // ─── Footer ────────────────────────────────────────────────────────────────
  let footer: ReactNode;
  let submit: (() => void) | undefined;
  if (step === 'guide') {
    footer = (
      <>
        {backButton(() => setStep('key'))}
        {cancelButton}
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
          I have the key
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
      submit = () => void checkKey();
      footer = (
        <>
          {backFromKey}
          {cancelButton}
          <Button
            variant="ghost"
            disabled={busy}
            onClick={() => finishWith(null, true)}
          >
            Continue without checking
          </Button>
          <Button
            variant="primary"
            loading={preflight.isPending}
            onClick={submit}
          >
            {preflight.isPending ? 'Checking…' : 'Try again'}
          </Button>
        </>
      );
    } else {
      if (gate === null && keyBody() !== null && problem !== 'key_oat') {
        submit = () => void checkKey();
      }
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
              Continue without checking
            </Button>
          ) : null}
          <Button
            variant="primary"
            loading={preflight.isPending}
            disabled={!submit}
            onClick={submit}
          >
            {preflight.isPending ? 'Checking…' : 'Check key'}
          </Button>
        </>
      );
    }
  } else if (step === 'workspace') {
    const mayContinueUnchecked =
      workspaceProblem === 'key_forbidden' ||
      workspaceProblem === 'probe_unreachable';
    if (workspaceId.trim() !== '') submit = () => void continueWithWorkspace();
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
        {mayContinueUnchecked && workspaceCheck && workspaceId.trim() !== '' ? (
          <Button
            variant="ghost"
            disabled={busy}
            onClick={() => finishUnverifiedWithWorkspace(workspaceCheck)}
          >
            Continue without checking
          </Button>
        ) : null}
        <Button
          variant="primary"
          loading={preflight.isPending}
          disabled={!submit}
          onClick={submit}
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
    if (isReplace || name.trim() !== '') submit = () => void once(save);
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
          disabled={!submit}
          onClick={submit}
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
        ? "This is an Admin key. It manages the organization and can't call models."
        : problem === 'key_enterprise_scoped'
          ? "This is an Enterprise management key. It can't call models."
          : problem === 'key_invalid'
            ? provider === 'anthropic'
              ? anthropicHost
                ? 'Anthropic rejected this key. Check for a typo, or whether it expired or was deleted.'
                : 'Your endpoint rejected this key.'
              : `${PROVIDER_LABELS[provider]} rejected this key. Check the key or the endpoint.`
            : problem === 'key_oat'
              ? 'That is a sign-in token, not an API key. It expires and cc-lb cannot renew it.'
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
              ? replacesNothing
                ? 'Paste the key'
                : 'Paste the new key'
              : `Paste your ${PROVIDER_LABELS[provider]} key`
          }
        />
        <Field label="API key" error={keyError} required>
          {/* Read-only, not disabled, while a check runs: disabling the
              focused field would drop keyboard focus to <body>. */}
          <Input
            type="password"
            className={cx(INPUT_CLASS, 'font-mono aria-busy:cursor-progress')}
            value={keyValue}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            placeholder={provider === 'anthropic' ? 'sk-ant-…' : undefined}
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
          />
        </Field>
        {/* Key-help slot: one help affordance. A rejection notice carries
            the Guide action itself, so the quiet link steps aside. */}
        {provider === 'anthropic' &&
          (keyRejected ? null : (
            <SdkButton
              type="button"
              className={QUIET_LINK_CLASS}
              disabled={busy}
              onClick={openGuide}
            >
              Don't have a key?
            </SdkButton>
          ))}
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
            showProblem={endpointRefused}
            onOpen={() => {
              setBaseUrl('');
              setEndpointRefused(false);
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
      ? `This key can't see workspace ${workspaceId.trim()}. Check the ID, or whether the key's account has access.`
      : undefined;
    body = (
      <div className="flex flex-col gap-3">
        <StepHeading
          title="Pick a workspace"
          subtitle={
            workspaceList
              ? 'Choose the workspace requests are billed to.'
              : 'Paste the ID of the workspace requests are billed to.'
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
          </div>
        ) : (
          <>
            <Field
              label="Workspace ID"
              error={workspaceFormatError ?? undefined}
              required
            >
              <Input
                className={cx(INPUT_CLASS, 'font-mono')}
                value={workspaceId}
                autoFocus
                spellCheck={false}
                placeholder="wrkspc_…"
                // A 404 is announced once, by the warning below.
                aria-invalid={workspaceNotFound || undefined}
                readOnly={busy}
                onChange={(e) => {
                  setWorkspaceId(e.target.value);
                  setWorkspaceFormatError(null);
                  setWorkspaceCheck(null);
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
              ? 'Anthropic rejected this key. Check for a typo, or whether it expired or was deleted.'
              : 'Your endpoint rejected this key.'}{' '}
            Go back and paste a new key.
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
          busy={busy}
        />
      </div>
    );
  } else {
    body = (
      <FinishStep
        provider={provider}
        customEndpoint={!anthropicHost}
        projectId={projectId}
        onProjectIdChange={setProjectId}
        final={final}
        unverified={unverified}
        inferenceDenied={
          problem === 'key_forbidden' || workspaceProblem === 'key_forbidden'
        }
        name={isReplace ? null : name}
        nameError={nameError}
        onNameChange={(next) => {
          setName(next);
          setNameError(null);
        }}
        readOnly={saving || unfinished !== null}
        deletesOld={isReplace && !replacesNothing}
        saveError={saveError}
      />
    );
  }

  return {
    rail: steps.map((s) =>
      s === 'finish' && isReplace ? { title: 'Save' } : STEP_META[s],
    ),
    activeIndex: Math.max(0, steps.indexOf(step === 'guide' ? 'key' : step)),
    stepKey: step,
    body: (
      <>
        {body}
        {unfinished && !saving ? <UnfinishedNote secret="key" /> : null}
      </>
    ),
    footer,
    busy,
    dirty:
      keyValue.trim() !== '' ||
      (!isReplace && endpointOpen && baseUrl.trim() !== ''),
    attempt,
    submit,
    unfinished,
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
          <Button size="sm" loading={busy} onClick={onRetry}>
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
          Use a standard API key instead.
          {guideAction}
        </Notice>
      );
    case 'key_enterprise_scoped':
      return (
        <Notice role="alert">
          Use an API key from Console instead.
          {guideAction}
        </Notice>
      );
    case 'key_invalid':
      return provider === 'anthropic' ? (
        customEndpoint ? (
          <Notice role="alert">
            Check the key and the base URL, then check the key again.
          </Notice>
        ) : (
          <Notice role="alert">
            Paste it again or create a fresh key.
            {guideAction}
          </Notice>
        )
      ) : detail ? (
        // The field already says the key was rejected; this is the reply.
        <Notice role="alert">{detail}</Notice>
      ) : null;
    case 'key_oat':
      return (
        <Notice role="alert">
          Sign in with Claude instead, so cc-lb can renew it.
          <span className="mt-0.5 block text-body-sm text-text-faint">
            Workload identity tokens do not work here either.
          </span>
        </Notice>
      );
    case 'key_forbidden':
      return (
        <Notice tone="warning" role="alert">
          {provider === 'anthropic'
            ? `The key is valid, but ${customEndpoint ? 'your endpoint' : 'Anthropic'} does not let it count tokens. Continue without checking to add it unverified.`
            : `The ${PROVIDER_LABELS[provider]} key is valid, but the provider refused the check. Continue without checking to add it unverified.`}
          {detail ? (
            <span className="mt-0.5 block text-body-sm text-text-faint">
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
          Try again to check the {checks}.
          {detail ? (
            <span className="mt-0.5 block text-body-sm text-text-faint">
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
      <StepHeading title="Create the key" />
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
          description="Reported usage; workspace can be changed"
          onActivate={() => onTierChange('full')}
        />
        <KindOption
          value="one"
          selected={tier === 'one'}
          icon={<KeyRound className="w-4 h-4" strokeWidth={1.75} />}
          title="One workspace"
          description="Estimated usage only"
          onActivate={() => onTierChange('one')}
        />
      </RadioGroup>
      <ol className="flex list-decimal flex-col gap-2 pl-5 text-body text-text marker:text-text-faint">
        <li>
          <ConsoleLink href={CONSOLE_KEYS_URL}>
            Open the API keys page
          </ConsoleLink>{' '}
          and select Create key
        </li>
        {tier === 'full' ? (
          <>
            <li>
              Linked account: a service account with the{' '}
              <span className="font-medium text-text">Admin</span> role
            </li>
            <li>
              Workspace:{' '}
              <span className="font-medium text-text">All workspaces</span>
            </li>
            <li>Expiration: as your organization requires</li>
          </>
        ) : (
          <>
            <li>Workspace: the one requests should be billed to</li>
            <li>Linked account: you or a service account</li>
          </>
        )}
        <li>Copy the key and paste it in the next step</li>
      </ol>
    </div>
  );
}

function FinishStep({
  provider,
  customEndpoint,
  projectId,
  onProjectIdChange,
  final,
  unverified,
  inferenceDenied,
  name,
  nameError,
  onNameChange,
  readOnly,
  deletesOld,
  saveError,
}: {
  provider: ProviderFamily;
  /** The key was checked at a proxy, so nothing was said by Anthropic. */
  customEndpoint: boolean;
  projectId: string;
  onProjectIdChange: (value: string) => void;
  final: PreflightResponse | null;
  unverified: boolean;
  inferenceDenied: boolean;
  /** `null` in replace mode: the upstream keeps its name. */
  name: string | null;
  nameError: string | null;
  onNameChange: (name: string) => void;
  readOnly: boolean;
  /** Saving replaces a credential that is stored today. */
  deletesOld: boolean;
  /** The server refused the save for a reason no step owns. */
  saveError: string | null;
}) {
  const ws = final?.workspace;
  const usageOk = final?.usage_report === 'ok';
  const replacing = name === null;
  const nameField = replacing ? null : (
    <Field label="Upstream name" error={nameError ?? undefined}>
      <Input
        className={INPUT_CLASS}
        value={name}
        autoFocus
        readOnly={readOnly}
        onChange={(e) => onNameChange(e.target.value)}
      />
    </Field>
  );
  const note = !replacing ? (
    <AddedNote />
  ) : deletesOld ? (
    <SavingNote>Saving deletes the old credential.</SavingNote>
  ) : null;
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
            subtitle="Unverified until a check passes."
          />
        ) : (
          <SuccessHeader title={`${label} key verified`} />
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
        <WizardFacts
          items={[
            {
              label: 'Key',
              value:
                final?.inference === 'ok' ? (
                  `Accepted by ${label}`
                ) : subscriptionOnly && !unverified ? (
                  'Muse Code only'
                ) : (
                  <span className="text-warn-text">Not verified</span>
                ),
              note: final ? undefined : 'not checked',
            },
            ...(replacing && (provider === 'openai' || provider === 'gemini')
              ? [
                  {
                    label: 'Project',
                    value: projectId ? (
                      <span className="font-mono text-[0.8125rem] font-normal">
                        {projectId}
                      </span>
                    ) : (
                      'Not set'
                    ),
                  },
                ]
              : []),
          ]}
        />
        {nameField}
        {replacing ||
        (provider !== 'openai' && provider !== 'gemini') ? null : (
          <Field label="Project ID (optional)">
            <Input
              className={cx(INPUT_CLASS, 'font-mono text-data')}
              value={projectId}
              readOnly={readOnly}
              onChange={(e) => onProjectIdChange(e.target.value)}
            />
          </Field>
        )}
        {note}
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
              ? `${customEndpoint ? 'Your endpoint' : 'Anthropic'} accepted the key but would not count tokens.`
              : undefined
          }
        />
      ) : (
        <SuccessHeader title="Key verified" />
      )}
      <WizardFacts
        items={[
          {
            label: 'Key',
            value:
              final?.inference === 'ok' ? (
                `Accepted by ${customEndpoint ? 'your endpoint' : 'Anthropic'}`
              ) : (
                <span className="text-warn-text">Not verified</span>
              ),
            note: final?.key_type
              ? `${KEY_TYPE_LABEL[final.key_type]} key`
              : undefined,
          },
          {
            label: 'Workspace',
            value:
              ws?.mode === 'bound'
                ? 'Fixed by the key'
                : ws?.mode === 'selected'
                  ? (ws.name ?? (ws.id ? shortWorkspaceId(ws.id) : 'Not set'))
                  : 'Not checked',
            note:
              ws?.mode === 'bound' && ws.id
                ? shortWorkspaceId(ws.id)
                : undefined,
          },
          {
            label: 'Usage figures',
            value:
              final === null || unverified
                ? 'Not checked'
                : usageOk
                  ? 'Reported by Anthropic'
                  : final.usage_report === 'error'
                    ? 'Estimated for now'
                    : 'Estimated',
          },
        ]}
      />
      {final && !unverified && customEndpoint ? (
        <Notice>Usage stays estimated: reports need api.anthropic.com.</Notice>
      ) : final && !unverified && final.usage_report === 'error' ? (
        <Notice>
          Anthropic didn't answer the usage check. Re-check it later to get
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
      {nameField}
      {note}
      {saveError ? (
        <Notice tone="danger" role="alert">
          {saveError}
        </Notice>
      ) : null}
    </div>
  );
}
