// One dialog for every way an operator attaches an account to cc-lb.

import { useQueryClient } from '@tanstack/react-query';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import {
  Cloud,
  ExternalLink,
  Fingerprint,
  KeyRound,
  UserRound,
} from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import { toast } from 'sonner';
import type {
  CredentialMode,
  Upstream,
  UpstreamCatalog,
  UpstreamKind,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  isDefaultProviderEndpoint,
  isMissingCredentialError,
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
  upstreamAuthMode,
} from '../../../lib/providers';
import {
  qk,
  useCreateFromOauthDraft,
  useUpstreamCatalog,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { ProviderLogo } from '../../ui/ProviderLogo';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  Skeleton,
} from '../../ui/primitives';
import {
  AccountCard,
  AddedNote,
  BrowserSignInPanel,
  ChoiceList,
  ChoiceRow,
  CodePasteField,
  CopyLinkButton,
  CustomEndpointDisclosure,
  DeviceCodePanel,
  endpointProblem,
  IdentityVerdictNotice,
  oauthNameSuggestion,
  QUIET_LINK_CLASS,
  SavingNote,
  SessionStartError,
  SessionTimer,
  SignInLink,
  StepBackButton,
  StepHeading,
  SuccessHeader,
  TokenLifetimeNote,
  UnavailableWifChoice,
  WizardDialog,
  type WizardStep,
} from './parts';
import { nameConflict, saveErrorMessage, useSingleFlight } from './saving';
import { useApiKeyConnect } from './useApiKeyConnect';
import {
  formatRemaining,
  identityOfResult,
  useOAuthConnectSession,
} from './useOAuthConnectSession';
import { useVertexConnect } from './useVertexConnect';
import { useWifConnect, wifUpstreamKindForProvider } from './useWifConnect';

/** `apikey` / `wif`: flows that own their own sub-steps. */
type StepId =
  | 'provider'
  | 'kind'
  | 'signin'
  | 'paste'
  | 'finish'
  | 'apikey'
  | 'vertex'
  | 'wif';

/** What the dialog is opened for; `null` keeps it closed. */
export type UpstreamConnectTarget =
  | {
      mode: 'create';
      initialWifIdentityId?: string;
      initialProvider?: ProviderFamily;
      initialCredentialMode?: 'wif' | 'api_key';
      linkFromUpstream?: { id: string; name: string };
    }
  | { mode: 'reconnect'; upstream: Upstream }
  | { mode: 'replace'; upstream: Upstream }
  | { mode: 'wif-replace'; upstream: Upstream };

export function UpstreamConnectDialog({
  target,
  onClose,
  onCreated,
}: {
  target: UpstreamConnectTarget | null;
  /** `unfinished`: an upstream this dialog created whose key was not stored. */
  onClose: (unfinished?: Upstream) => void;
  /** Called with the new upstream so the caller can select it (and finish linking). */
  onCreated: (upstream: Upstream) => void | Promise<void>;
}) {
  // `null` is the closed state: nothing mounts, so each opening starts from a
  // clean slate (and a fresh sign-in session) in the keyed child.
  if (!target) return null;
  if (target.mode === 'replace') {
    return (
      <ReplaceKeyDialogBody
        key={target.upstream.id}
        upstream={target.upstream}
        onClose={() => onClose()}
      />
    );
  }
  if (target.mode === 'wif-replace') {
    return (
      <WifReplaceDialogBody
        key={target.upstream.id}
        upstream={target.upstream}
        onClose={() => onClose()}
      />
    );
  }
  return (
    <ConnectDialogBody
      key={
        target.mode === 'create'
          ? `create:${target.initialWifIdentityId ?? ''}:${target.initialProvider ?? ''}:${target.initialCredentialMode ?? ''}:${target.linkFromUpstream?.id ?? ''}`
          : target.upstream.id
      }
      target={target}
      onClose={onClose}
      onCreated={onCreated}
    />
  );
}

/** Install or replace a stored key, Google credential, or WIF configuration. */
function ReplaceKeyDialogBody({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  if (
    upstream.kind === 'vertex_api_key' ||
    upstream.kind === 'vertex_credential'
  ) {
    return <VertexReplaceDialogBody upstream={upstream} onClose={onClose} />;
  }
  return <LegacyReplaceKeyDialogBody upstream={upstream} onClose={onClose} />;
}

function WifReplaceDialogBody({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  const isEditWif = upstream.credential_mode === 'wif';
  const requestClose = () => guard.guardClose(onClose);
  const wif = useWifConnect({
    replace: upstream,
    provider: providerOf(upstream.kind),
    onCancel: onClose,
    onDone: onClose,
  });
  const guard = useDirtyGuard({ dirty: wif.dirty });
  return (
    <>
      <WizardDialog
        title={
          isEditWif
            ? `Edit workload identity for ${upstream.name}`
            : `Switch ${upstream.name} to workload identity`
        }
        description={
          isEditWif ? undefined : 'Saving deletes the current key from cc-lb.'
        }
        steps={wif.rail}
        activeIndex={wif.activeIndex}
        stepKey={wif.stepKey}
        status={wif.statusSlot}
        footer={wif.footer}
        busy={wif.busy}
        attempt={wif.attempt}
        onSubmit={wif.submit}
        onClose={requestClose}
      >
        {wif.body}
      </WizardDialog>
      <DirtyGuardDialog guard={guard} subject={upstream.name} />
    </>
  );
}

function LegacyReplaceKeyDialogBody({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  const fromWif = upstream.credential_mode === 'wif';
  const requestClose = () => guard.guardClose(onClose);
  const apiKey = useApiKeyConnect({
    replace: upstream,
    onCancel: onClose,
    onDone: onClose,
  });
  const guard = useDirtyGuard({ dirty: apiKey.dirty });
  const missing = isMissingCredentialError(upstream.status.last_apply_error);
  return (
    <>
      <WizardDialog
        title={
          fromWif
            ? `Switch ${upstream.name} to an API key`
            : missing
              ? `Add key for ${upstream.name}`
              : `Replace key for ${upstream.name}`
        }
        description={
          fromWif ? 'Saving removes the workload identity settings.' : undefined
        }
        steps={apiKey.rail}
        activeIndex={apiKey.activeIndex}
        stepKey={apiKey.stepKey}
        footer={apiKey.footer}
        busy={apiKey.busy}
        attempt={apiKey.attempt}
        onSubmit={apiKey.submit}
        onClose={requestClose}
      >
        {apiKey.body}
      </WizardDialog>
      <DirtyGuardDialog guard={guard} subject={upstream.name} />
    </>
  );
}

function VertexReplaceDialogBody({
  upstream,
  onClose,
}: {
  upstream: Upstream;
  onClose: () => void;
}) {
  const can = useOrdinaryPermission();
  const fromWif = upstream.credential_mode === 'wif';
  const requestClose = () => guard.guardClose(onClose);
  const vertex = useVertexConnect({
    replace: upstream,
    onCancel: onClose,
    onDone: onClose,
  });
  const guard = useDirtyGuard({ dirty: vertex.dirty });
  const missing = isMissingCredentialError(upstream.status.last_apply_error);
  return (
    <>
      <WizardDialog
        title={
          fromWif
            ? `Switch ${upstream.name} to a Google credential`
            : !can('upstream_credentials:update')
              ? `Edit connection for ${upstream.name}`
              : upstream.kind === 'vertex_credential'
                ? `${upstream.api_key_access && !missing ? 'Replace' : 'Add'} credential for ${upstream.name}`
                : `${missing ? 'Add' : 'Replace'} key for ${upstream.name}`
        }
        description={
          fromWif ? 'Saving removes the workload identity settings.' : undefined
        }
        steps={vertex.rail}
        activeIndex={vertex.activeIndex}
        stepKey={vertex.activeIndex}
        footer={vertex.footer}
        busy={vertex.busy}
        attempt={vertex.attempt}
        onSubmit={vertex.submit}
        onClose={requestClose}
      >
        {vertex.body}
      </WizardDialog>
      <DirtyGuardDialog guard={guard} subject={upstream.name} />
    </>
  );
}

function ConnectDialogBody({
  target,
  onClose,
  onCreated,
}: {
  target: Exclude<
    UpstreamConnectTarget,
    { mode: 'replace' } | { mode: 'wif-replace' }
  >;
  onClose: (unfinished?: Upstream) => void;
  onCreated: (upstream: Upstream) => void | Promise<void>;
}) {
  const upstream = target.mode === 'reconnect' ? target.upstream : null;
  const isCreate = upstream === null;
  const initialWifIdentityId =
    target.mode === 'create' ? target.initialWifIdentityId : undefined;
  const initialProvider =
    target.mode === 'create' ? target.initialProvider : undefined;
  const initialCredentialMode =
    target.mode === 'create' ? target.initialCredentialMode : undefined;
  const linkFromUpstream =
    target.mode === 'create' ? target.linkFromUpstream : undefined;
  const directWifStart = Boolean(
    initialProvider &&
      (initialWifIdentityId || initialCredentialMode === 'wif'),
  );
  const directApiKeyStart = Boolean(
    initialProvider && initialCredentialMode === 'api_key',
  );
  const lockKindForLink = Boolean(linkFromUpstream);
  const queryClient = useQueryClient();
  const [step, setStep] = useState<StepId>(
    directWifStart
      ? 'wif'
      : directApiKeyStart
        ? 'apikey'
        : lockKindForLink && initialProvider
          ? 'kind'
          : isCreate
            ? 'provider'
            : 'signin',
  );
  const catalogQ = useUpstreamCatalog(
    isCreate && (Boolean(initialWifIdentityId) || step === 'kind'),
  );
  const cachedCatalog =
    catalogQ?.data ??
    queryClient.getQueryData<UpstreamCatalog>(qk.upstreamCatalog);

  // Reconnect's #1 risk is signing in with the wrong Claude account because
  // the browser is logged into another one, so the previous account is shown
  // up front and handed to the session for the identity verdict.
  const meta = useUpstreamSubscriptionMetadata(upstream?.id ?? '');
  const previousAccount = identityOfResult(meta.data);
  const oauthStatus = useUpstreamOAuthStatus(upstream?.id ?? null);
  // An upstream with no stored credential is being connected for the first
  // time — say "Connect", not "Reconnect", exactly like its nudge does.
  const firstConnect =
    upstream !== null && oauthStatus.data?.has_credentials === false;

  const [provider, setProvider] = useState<ProviderFamily>(() =>
    upstream ? providerOf(upstream.kind) : (initialProvider ?? 'anthropic'),
  );
  const [kind, setKind] = useState<UpstreamKind>(() =>
    upstream
      ? upstream.kind
      : (directWifStart || initialWifIdentityId) && initialProvider
        ? (wifUpstreamKindForProvider(initialProvider) ?? 'anthropic_api_key')
        : directApiKeyStart && initialProvider
          ? (`${initialProvider}_api_key` as UpstreamKind)
          : 'anthropic_oauth',
  );
  const [credentialMode, setCredentialMode] = useState<CredentialMode>(() =>
    upstream
      ? (upstream.credential_mode ??
        (upstreamAuthMode(upstream.kind) === 'subscription'
          ? 'oauth'
          : 'stored_secret'))
      : directWifStart || initialWifIdentityId
        ? 'wif'
        : directApiKeyStart
          ? 'stored_secret'
          : 'oauth',
  );
  const [sessionWanted, setSessionWanted] = useState(!isCreate);

  const session = useOAuthConnectSession(
    upstream
      ? {
          mode: 'reconnect',
          upstreamId: upstream.id,
          provider,
        }
      : { mode: 'create', provider },
    { previousAccount, enabled: sessionWanted },
  );
  const createFromDraft = useCreateFromOauthDraft();
  const once = useSingleFlight();
  // Which sign-in page was opened, and whether a code waits in the field:
  // from then on closing loses something.
  const sessionId = `${session.authorizeUrl ?? session.verificationUrl}|${session.userCode}`;
  const [openedSession, setOpenedSession] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const signInOpened = () => setOpenedSession(sessionId);

  const [oauthName, setOauthName] = useState('');
  const [oauthNameError, setOauthNameError] = useState<string | null>(null);
  const [oauthSaveError, setOauthSaveError] = useState<string | null>(null);
  const [oauthEndpointRefused, setOauthEndpointRefused] = useState(false);
  const [attempt, setAttempt] = useState(0);
  // Base URL is a rare need: hidden behind "Use a custom endpoint", as in the
  // API-key flow. Anthropic itself (or an empty field) is the default.
  const [oauthEndpointOpen, setOauthEndpointOpen] = useState(false);
  const [oauthBaseUrl, setOauthBaseUrl] = useState('');
  const finishCreate = async (created: Upstream) => {
    guard.release();
    await onCreated(created);
    onClose();
  };
  const closeNow = () =>
    onClose(apiKey.unfinished ?? vertex.unfinished ?? undefined);
  const apiKey = useApiKeyConnect({
    replace: null,
    provider,
    onCancel: closeNow,
    onBackToKind: directApiKeyStart ? undefined : () => setStep('kind'),
    onSignInInstead: lockKindForLink
      ? undefined
      : () => {
          setProvider('anthropic');
          setKind('anthropic_oauth');
          setSessionWanted(true);
          setStep('signin');
        },
    onDone: finishCreate,
  });
  const vertex = useVertexConnect({
    replace: null,
    onCancel: closeNow,
    onBackToKind: lockKindForLink ? undefined : () => setStep('kind'),
    onDone: finishCreate,
  });
  const wif = useWifConnect({
    replace: null,
    provider,
    initialIdentityId: initialWifIdentityId,
    enabled: step === 'wif',
    onCancel: closeNow,
    onBackToKind: directWifStart
      ? undefined
      : () => setStep(initialWifIdentityId ? 'provider' : 'kind'),
    onDone: finishCreate,
  });
  const inWifFlow = isCreate && credentialMode === 'wif';
  const inApiKeyFlow =
    isCreate &&
    !inWifFlow &&
    upstreamAuthMode(kind) === 'api_key' &&
    kind !== 'vertex_api_key';
  const inVertexFlow = isCreate && !inWifFlow && kind === 'vertex_api_key';

  const outcome = session.outcome;
  useEffect(() => {
    if (!outcome) return;
    const draft = isCreate ? outcome.draft : null;
    if (draft) {
      setOauthName((current) =>
        current.trim() ? current : oauthNameSuggestion(provider, draft),
      );
    }
    if (step === 'signin') setStep('finish');
  }, [isCreate, outcome, provider, step]);
  const saving = createFromDraft.isPending;
  // A device sign-in asks again every few seconds; that holds nothing up.
  const busy =
    (session.completing && session.flow !== 'device_code') ||
    saving ||
    apiKey.busy ||
    vertex.busy ||
    wif.busy;
  const draftExpired =
    isCreate && step === 'finish' && session.phase === 'expired';
  const signingIn =
    (step === 'signin' || step === 'paste') && session.phase === 'ready';
  const losesSignIn =
    // Whatever step is open: a device sign-in finishes on its own.
    (isCreate && outcome !== null && session.phase !== 'expired') ||
    (signingIn && (openedSession === sessionId || code !== ''));

  const usesPaste =
    provider !== 'xai' &&
    provider !== 'muse' &&
    (provider !== 'openai' || session.flow === 'paste_code');
  const steps: Exclude<StepId, 'apikey' | 'vertex' | 'wif'>[] = [
    ...(isCreate ? (['provider', 'kind'] as const) : []),
    'signin',
    ...(usesPaste ? (['paste'] as const) : []),
    'finish',
  ];
  const neutralCreateRail =
    isCreate && (step === 'provider' || step === 'kind');
  const rail = neutralCreateRail
    ? [
        stepMeta('provider', true),
        stepMeta('kind', true),
        // Every path ends this way; the exact steps follow from the choice.
        { title: 'Credential' },
        stepMeta('finish', true),
      ]
    : inWifFlow
      ? directWifStart
        ? [...wif.rail]
        : initialWifIdentityId
          ? [stepMeta('provider', true), ...wif.rail]
          : [stepMeta('provider', true), stepMeta('kind', true), ...wif.rail]
      : inVertexFlow
        ? [stepMeta('provider', true), stepMeta('kind', true), ...vertex.rail]
        : inApiKeyFlow
          ? [stepMeta('provider', true), stepMeta('kind', true), ...apiKey.rail]
          : steps.map((id) => stepMeta(id, isCreate));
  const stepIndex = neutralCreateRail
    ? step === 'provider'
      ? 0
      : 1
    : inWifFlow
      ? directWifStart
        ? wif.activeIndex
        : initialWifIdentityId
          ? step === 'provider'
            ? 0
            : 1 + wif.activeIndex
          : step === 'provider'
            ? 0
            : step === 'kind'
              ? 1
              : 2 + wif.activeIndex
      : inVertexFlow
        ? step === 'provider'
          ? 0
          : step === 'kind'
            ? 1
            : 2 + vertex.activeIndex
        : inApiKeyFlow
          ? step === 'provider'
            ? 0
            : step === 'kind'
              ? 1
              : 2 + apiKey.activeIndex
          : step === 'apikey' || step === 'vertex' || step === 'wif'
            ? 0
            : Math.max(0, steps.indexOf(step as (typeof steps)[number]));

  const guard = useDirtyGuard({
    dirty: losesSignIn || apiKey.dirty || vertex.dirty || wif.dirty,
    // The dialog edits no listed upstream: the page may open the one it just
    // created while its key is still being saved.
    searchKeys: [],
  });
  const requestClose = () => {
    if (!busy) guard.guardClose(closeNow);
  };

  const selectProviderAndContinue = (next: ProviderFamily) => {
    setProvider(next);
    if (initialWifIdentityId) {
      const nextKind = wifUpstreamKindForProvider(next) ?? 'anthropic_api_key';
      setKind(nextKind);
      setCredentialMode('wif');
      setSessionWanted(false);
      setStep('wif');
      return;
    }
    setKind(`${next}_oauth` as UpstreamKind);
    setCredentialMode('oauth');
    if (next !== provider) {
      setCode('');
      // A sign-in starts once its method is chosen again.
      setSessionWanted(false);
    }
    setStep('kind');
  };

  const continueWithKind = (
    nextKind: UpstreamKind,
    nextMode: CredentialMode,
  ) => {
    setKind(nextKind);
    setCredentialMode(nextMode);
    if (nextMode === 'wif') {
      setSessionWanted(false);
      setStep('wif');
    } else if (upstreamAuthMode(nextKind) === 'subscription') {
      setSessionWanted(true);
      setStep('signin');
    } else if (nextKind === 'vertex_api_key') {
      setSessionWanted(false);
      setStep('vertex');
    } else {
      setSessionWanted(false);
      setStep('apikey');
    }
  };

  const submitCode = async (code: string) => {
    const result = await session.complete(code);
    if (!result) return;
    const draft = isCreate ? result.draft : null;
    if (draft) {
      setOauthName((current) =>
        current.trim() ? current : oauthNameSuggestion(provider, draft),
      );
    }
    setStep('finish');
  };
  const saveOauth = async () => {
    const draft = outcome?.draft;
    if (!draft || saving) return;
    if (oauthEndpointOpen && endpointProblem(oauthBaseUrl) !== null) {
      setOauthEndpointRefused(true);
      setAttempt((count) => count + 1);
      return;
    }
    setOauthNameError(null);
    setOauthSaveError(null);
    try {
      const customBase =
        oauthEndpointOpen && !isDefaultProviderEndpoint(kind, oauthBaseUrl)
          ? oauthBaseUrl.trim()
          : null;
      const created = await createFromDraft.mutateAsync({
        state_token: draft.state_token,
        name: oauthName.trim(),
        // Anthropic itself is the default, never stored as a custom value.
        ...(customBase ? { base_url: customBase } : {}),
      });
      toast.success(`${created.name} added`);
      await finishCreate(created);
    } catch (error) {
      const conflict = nameConflict(error);
      if (conflict !== null) setOauthNameError(conflict);
      else setOauthSaveError(saveErrorMessage(error));
    }
  };

  const title = isCreate
    ? initialWifIdentityId || initialCredentialMode === 'wif'
      ? 'Add upstream with workload identity'
      : 'Add upstream'
    : `${firstConnect ? 'Connect' : 'Reconnect'} ${upstream.name}`;
  const wizardStepKey =
    step === 'wif'
      ? `${step}:${wif.stepKey}`
      : step === 'apikey'
        ? `${step}:${apiKey.stepKey}`
        : `${step}:${stepIndex}:${rail[stepIndex]?.title ?? ''}`;
  // The steps of a flow with fields of its own; the choices have none.
  const flow =
    step === 'apikey'
      ? apiKey
      : step === 'vertex'
        ? vertex
        : step === 'wif'
          ? wif
          : null;
  const submitOauth =
    isCreate && step === 'finish' && !draftExpired && oauthName.trim()
      ? () => void once(saveOauth)
      : undefined;

  // Back and Cancel are sibling actions: same variant and size.
  const backButton = (to: StepId) => (
    <StepBackButton busy={busy} onClick={() => setStep(to)} />
  );
  const cancelButton = (
    <Button disabled={busy} onClick={closeNow}>
      Cancel
    </Button>
  );

  let footer: ReactNode;
  if (step === 'provider') {
    footer = cancelButton;
  } else if (step === 'kind') {
    footer = (
      <>
        {lockKindForLink ? null : backButton('provider')}
        {cancelButton}
      </>
    );
  } else if (step === 'signin') {
    footer = (
      <>
        {isCreate ? backButton('kind') : null}
        {cancelButton}
      </>
    );
  } else if (step === 'paste') {
    footer = (
      <>
        {backButton('signin')}
        {cancelButton}
      </>
    );
  } else if (step === 'apikey') {
    footer = apiKey.footer;
  } else if (step === 'vertex') {
    footer = vertex.footer;
  } else if (step === 'wif') {
    footer = wif.footer;
  } else if (isCreate) {
    footer = draftExpired ? (
      <>
        {cancelButton}
        <Button
          variant="primary"
          onClick={() => {
            setCode('');
            void session.restart();
            setStep('signin');
          }}
        >
          Sign in again
        </Button>
      </>
    ) : (
      <>
        {cancelButton}
        <Button
          variant="primary"
          data-testid="upstream-connect-submit"
          loading={createFromDraft.isPending}
          disabled={!submitOauth}
          onClick={submitOauth}
        >
          {createFromDraft.isPending ? 'Adding…' : 'Add upstream'}
        </Button>
      </>
    );
  } else {
    footer = (
      <Button variant="primary" data-step-focus="" onClick={() => onClose()}>
        Done
      </Button>
    );
  }

  return (
    <>
      <WizardDialog
        title={title}
        steps={rail}
        activeIndex={stepIndex}
        stepKey={wizardStepKey}
        status={step === 'wif' ? wif.statusSlot : undefined}
        footer={footer}
        busy={busy}
        attempt={flow ? flow.attempt : attempt}
        onSubmit={flow ? flow.submit : submitOauth}
        onClose={requestClose}
      >
        {linkFromUpstream ? (
          <Notice tone="info" className="mb-4" role="status">
            Once added, it is linked to{' '}
            <span className="font-medium text-text">
              {linkFromUpstream.name}
            </span>
            .
          </Notice>
        ) : null}
        {step === 'provider' ? (
          <ProviderStep
            wifIdentityId={
              catalogQ.data &&
              !catalogQ.data.wif_runtime?.identities.some(
                (item) => item.id === initialWifIdentityId,
              )
                ? undefined
                : initialWifIdentityId
            }
            loading={
              Boolean(initialWifIdentityId) && Boolean(catalogQ?.isLoading)
            }
            allowedProviders={(() => {
              if (!initialWifIdentityId) return undefined;
              const entry = catalogQ?.data?.wif_runtime?.identities.find(
                (item) => item.id === initialWifIdentityId,
              );
              const raw = entry?.compatible_providers ?? [];
              if (raw.length === 0) {
                return ['anthropic', 'openai', 'gemini'] as ProviderFamily[];
              }
              return Array.from(
                new Set(raw.map((p) => (p === 'vertex' ? 'gemini' : p))),
              ) as ProviderFamily[];
            })()}
            onSelectProvider={selectProviderAndContinue}
          />
        ) : null}

        {step === 'kind' ? (
          <KindStep
            provider={provider}
            hideSubscription={lockKindForLink}
            wifConfigured={
              cachedCatalog?.wif_runtime
                ? cachedCatalog.wif_runtime.identities.length > 0
                : undefined
            }
            onSelectAndContinue={continueWithKind}
          />
        ) : null}

        {step === 'apikey' ? apiKey.body : null}

        {step === 'vertex' ? vertex.body : null}

        {step === 'wif' ? wif.body : null}

        {step === 'signin' ? (
          <div className="flex flex-col gap-4">
            <StepHeading
              title={
                provider === 'openai'
                  ? 'Sign in with ChatGPT'
                  : provider === 'gemini'
                    ? 'Sign in with Google'
                    : provider === 'xai'
                      ? 'Sign in with Grok'
                      : provider === 'muse'
                        ? 'Sign in with Meta'
                        : 'Sign in with Claude'
              }
            />
            {upstream && !firstConnect && previousAccount ? (
              <div className="flex max-w-lg flex-col gap-1.5">
                <AccountCard
                  account={previousAccount}
                  provider={provider}
                  label="Sign in as this account"
                />
                <p className="text-body-sm text-text-muted">
                  Signing in as someone else moves this upstream to that
                  account.
                </p>
              </div>
            ) : null}
            {provider === 'openai' ? (
              session.flow === 'paste_code' ? (
                <>
                  <p className="max-w-[65ch] text-body text-text-muted">
                    ChatGPT Plus, Pro or Team.
                  </p>
                  <BrowserSignInPanel
                    session={session}
                    onOpened={() => {
                      signInOpened();
                      setStep('paste');
                    }}
                    onHaveAddress={() => setStep('paste')}
                  />
                </>
              ) : (
                <DeviceCodePanel session={session} onOpened={signInOpened} />
              )
            ) : provider === 'xai' ? (
              <DeviceCodePanel
                session={session}
                label="Sign in with Grok"
                onOpened={signInOpened}
              />
            ) : provider === 'muse' ? (
              <DeviceCodePanel
                session={session}
                label="Sign in with Meta"
                hint="Open the page and enter this code. Meta limits this subscription to requests from Muse Code; other clients need an API key."
                onOpened={signInOpened}
              />
            ) : provider === 'gemini' ? (
              <>
                <p className="max-w-[65ch] text-body text-text-muted">
                  Use the Google account with the AI plan and approve
                  Antigravity.
                </p>
                <BrowserSignInPanel
                  session={session}
                  onOpened={() => {
                    signInOpened();
                    setStep('paste');
                  }}
                  onHaveAddress={() => setStep('paste')}
                />
              </>
            ) : (
              <>
                <p className="max-w-[65ch] text-body text-text-muted">
                  Approve in the Claude tab, then copy the code back here.
                </p>
                <div className="flex flex-col items-start gap-2.5">
                  <SignInLink
                    session={session}
                    className="w-full sm:w-auto"
                    onOpened={() => {
                      signInOpened();
                      setStep('paste');
                    }}
                  />
                  {session.phase === 'ready' ? (
                    <SdkButton
                      type="button"
                      onClick={() => setStep('paste')}
                      className={QUIET_LINK_CLASS}
                    >
                      I already have a code
                    </SdkButton>
                  ) : null}
                </div>
              </>
            )}
          </div>
        ) : null}

        {step === 'paste' ? (
          <div className="flex flex-col gap-4">
            <StepHeading
              title="Paste the code"
              subtitle={
                provider === 'openai' && session.flow === 'paste_code'
                  ? "The tab ends on a page that won't load. Paste its full address here."
                  : provider === 'gemini'
                    ? "The tab ends on a page that won't load. Paste its full address, or the code."
                    : 'Paste the code or the whole page address.'
              }
            />
            <CodePasteField
              session={session}
              autoFocus
              placeholder={
                provider === 'openai' && session.flow === 'paste_code'
                  ? 'Paste the localhost:1455 address'
                  : provider === 'gemini'
                    ? 'Paste the localhost:51121 address or code'
                    : undefined
              }
              onSubmit={(code) => void submitCode(code)}
              value={code}
              onChange={setCode}
            />
            {session.phase === 'ready' && session.authorizeUrl ? (
              <a
                href={session.authorizeUrl}
                target="_blank"
                rel="noopener noreferrer"
                onClick={signInOpened}
                className={cx(
                  QUIET_LINK_CLASS,
                  'inline-flex items-center gap-1',
                )}
              >
                <ExternalLink className="w-3 h-3" strokeWidth={1.75} />
                Open the sign-in page again
              </a>
            ) : null}
          </div>
        ) : null}

        {step === 'finish' && outcome ? (
          isCreate ? (
            <div className="flex flex-col gap-4">
              <SuccessHeader
                title="Signed in"
                subtitle="Check that this is the right account."
              />
              <AccountCard
                account={outcome.account}
                provider={provider}
                tone="ok"
                label="Connected account"
              />
              <TokenLifetimeNote outcome={outcome} />
              <Field label="Upstream name" error={oauthNameError ?? undefined}>
                <Input
                  className={INPUT_CLASS}
                  value={oauthName}
                  autoFocus
                  readOnly={saving}
                  onChange={(e) => {
                    setOauthName(e.target.value);
                    setOauthNameError(null);
                  }}
                />
              </Field>
              <CustomEndpointDisclosure
                open={oauthEndpointOpen}
                value={oauthBaseUrl}
                busy={saving}
                showProblem={oauthEndpointRefused}
                onOpen={() => {
                  setOauthBaseUrl('');
                  setOauthEndpointRefused(false);
                  setOauthEndpointOpen(true);
                }}
                onChange={setOauthBaseUrl}
                onUseDefault={() => {
                  setOauthBaseUrl('');
                  setOauthEndpointOpen(false);
                }}
              />
              {draftExpired ? (
                <Notice tone="warning" role="alert">
                  This sign-in expired. Sign in again.
                </Notice>
              ) : session.remainingMs < 300_000 ? (
                <p className="text-body-sm text-warn-text tabular-nums">
                  Add the upstream within {formatRemaining(session.remainingMs)}
                  . The sign-in expires after that.
                </p>
              ) : null}
              <AddedNote />
              {oauthSaveError ? (
                <Notice tone="danger" role="alert">
                  {oauthSaveError}
                </Notice>
              ) : null}
            </div>
          ) : (
            <div className="flex flex-col gap-4">
              <SuccessHeader
                title={firstConnect ? 'Connected' : 'Reconnected'}
              />
              {outcome.verdict !== 'different' && outcome.account ? (
                <AccountCard
                  account={outcome.account}
                  provider={outcome.provider}
                  tone="ok"
                  label="Now"
                />
              ) : null}
              <IdentityVerdictNotice
                outcome={outcome}
                onRetry={() => void session.retryAccount()}
              />
              <TokenLifetimeNote outcome={outcome} />
              {upstream.enabled ? null : (
                <SavingNote>
                  {upstream.name} is still turned off. Turn it on to send
                  requests to it.
                </SavingNote>
              )}
            </div>
          )
        ) : null}

        {step === 'signin' || step === 'paste' ? (
          <div className="mt-4 flex flex-col gap-2">
            {session.startNotice ? (
              <Notice tone="info" role="status">
                {session.startNotice}
              </Notice>
            ) : null}
            <div className="flex items-center gap-4">
              {/* An ended device sign-in says so where its code was. */}
              {session.phase === 'expired' &&
              session.flow === 'device_code' ? null : (
                <SessionTimer
                  session={session}
                  onRestart={() => {
                    setCode('');
                    void session.restart();
                    setStep('signin');
                  }}
                />
              )}
              {step === 'signin' &&
              provider === 'anthropic' &&
              session.phase === 'ready' ? (
                <CopyLinkButton authorizeUrl={session.authorizeUrl} />
              ) : null}
            </div>
            <SessionStartError session={session} />
          </div>
        ) : null}
      </WizardDialog>

      <DirtyGuardDialog
        guard={guard}
        description={losesSignIn ? 'Closing discards this sign-in.' : null}
      />
    </>
  );
}

function stepMeta(
  id: Exclude<StepId, 'apikey' | 'wif'>,
  isCreate: boolean,
): WizardStep {
  switch (id) {
    case 'provider':
      return { title: 'Provider' };
    case 'kind':
      return { title: 'Method' };
    case 'vertex':
      return { title: 'Type' };
    case 'signin':
      return { title: 'Sign in' };
    case 'paste':
      return { title: 'Paste code' };
    case 'finish':
      return { title: isCreate ? 'Name' : 'Done' };
  }
}

function ProviderStep({
  wifIdentityId,
  loading = false,
  allowedProviders,
  onSelectProvider,
}: {
  wifIdentityId?: string;
  loading?: boolean;
  allowedProviders?: readonly ProviderFamily[];
  onSelectProvider: (provider: ProviderFamily) => void;
}) {
  const options = allowedProviders
    ? PROVIDER_FAMILIES.filter((opt) => allowedProviders.includes(opt))
    : PROVIDER_FAMILIES;
  return (
    <div className="flex flex-col gap-4">
      <StepHeading
        title="Choose a provider"
        subtitle={
          wifIdentityId ? (
            <>
              The upstream signs in with workload identity{' '}
              <span className="font-mono text-[0.8125rem] text-text">
                {wifIdentityId}
              </span>
              .
            </>
          ) : undefined
        }
      />
      {loading ? (
        <div
          role="status"
          aria-label="Loading providers"
          className="flex flex-col gap-3 py-2"
        >
          <Skeleton className="h-10" />
          <Skeleton className="h-10" />
        </div>
      ) : (
        <ChoiceList legend="Provider">
          {options.map((option) => (
            <ChoiceRow
              key={option}
              icon={<ProviderLogo provider={option} size={18} />}
              title={PROVIDER_LABELS[option]}
              onClick={() => onSelectProvider(option)}
            />
          ))}
        </ChoiceList>
      )}
    </div>
  );
}

/** The plans a subscription sign-in takes, where the word alone is not enough. */
const PLANS: Partial<Record<ProviderFamily, string>> = {
  anthropic: 'Claude Pro or Max',
  openai: 'ChatGPT Plus, Pro or Team',
  gemini: 'Google AI Pro or Ultra',
  muse: 'Serves Muse Code only',
};

function KindStep({
  provider,
  hideSubscription = false,
  wifConfigured,
  onSelectAndContinue,
}: {
  provider: ProviderFamily;
  hideSubscription?: boolean;
  /** `undefined` while the server settings are unknown. */
  wifConfigured?: boolean;
  onSelectAndContinue: (kind: UpstreamKind, mode: CredentialMode) => void;
}) {
  const wifKind = wifUpstreamKindForProvider(provider);
  const wifIcon = <Fingerprint className="size-4" strokeWidth={1.75} />;

  return (
    <div className="flex flex-col gap-4">
      <StepHeading title={`Sign in to ${PROVIDER_LABELS[provider]}`} />
      <ChoiceList legend="Sign-in method">
        {hideSubscription ? null : (
          <ChoiceRow
            icon={<UserRound className="size-4" strokeWidth={1.75} />}
            title="Subscription"
            description={PLANS[provider]}
            onClick={() =>
              onSelectAndContinue(`${provider}_oauth` as UpstreamKind, 'oauth')
            }
          />
        )}
        <ChoiceRow
          icon={<KeyRound className="size-4" strokeWidth={1.75} />}
          title="API key"
          description="Billed by use"
          onClick={() =>
            onSelectAndContinue(
              `${provider}_api_key` as UpstreamKind,
              'stored_secret',
            )
          }
        />
        {provider === 'gemini' ? (
          <ChoiceRow
            icon={<Cloud className="size-4" strokeWidth={1.75} />}
            title="Google Cloud"
            description="Vertex AI, with a key or a credential file"
            onClick={() =>
              onSelectAndContinue('vertex_api_key', 'stored_secret')
            }
          />
        ) : null}
        {wifKind ? (
          wifConfigured === false ? (
            <UnavailableWifChoice icon={wifIcon} />
          ) : (
            <ChoiceRow
              icon={wifIcon}
              title="Workload identity"
              badge="Keyless"
              description="No stored secret"
              onClick={() => onSelectAndContinue(wifKind, 'wif')}
            />
          )
        ) : null}
      </ChoiceList>
    </div>
  );
}
