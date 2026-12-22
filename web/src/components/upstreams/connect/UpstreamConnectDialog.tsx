// One dialog for every way an operator attaches an account to cc-lb.

import { useQueryClient } from '@tanstack/react-query';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import {
  Cloud,
  CornerUpLeft,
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
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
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
import { apiKeyUsable } from '../ApiKeyNotice';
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
  IdentityVerdictNotice,
  NextNote,
  oauthNameSuggestion,
  QUIET_LINK_CLASS,
  SessionStartError,
  SessionTimer,
  SignInLink,
  StepHeading,
  SuccessHeader,
  TokenLifetimeNote,
  UnavailableWifChoice,
  WizardDialog,
  type WizardStep,
} from './parts';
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

const PENDING_INPUT_CLASS =
  'disabled:cursor-not-allowed disabled:border-subtle disabled:text-text-faint';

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
  onClose: () => void;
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
        onClose={onClose}
      />
    );
  }
  if (target.mode === 'wif-replace') {
    return (
      <WifReplaceDialogBody
        key={target.upstream.id}
        upstream={target.upstream}
        onClose={onClose}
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
    onCancel: requestClose,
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
          isEditWif
            ? 'The current settings stay active until you save.'
            : 'The current key keeps working until you save. Saving deletes it from cc-lb once the exchange is verified.'
        }
        steps={wif.rail}
        activeIndex={wif.activeIndex}
        stepKey={wif.stepKey}
        status={wif.statusSlot}
        footer={wif.footer}
        busy={wif.busy}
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
    onCancel: requestClose,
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
          fromWif
            ? 'Workload identity keeps working until you save. Saving removes its settings and stores the key.'
            : apiKeyUsable(upstream.api_key_access ?? null)
              ? 'The current key keeps working until you save.'
              : missing
                ? 'This upstream is not serving now. It takes requests once you save a key.'
                : 'Requests use the new key once you save.'
        }
        steps={apiKey.rail}
        activeIndex={apiKey.activeIndex}
        stepKey={apiKey.rail[apiKey.activeIndex]?.title ?? apiKey.activeIndex}
        footer={apiKey.footer}
        busy={apiKey.busy}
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
  const canEditTarget =
    !fromWif && upstream.vertex?.express === false && can('upstreams:update');
  const requestClose = () => guard.guardClose(onClose);
  const vertex = useVertexConnect({
    replace: upstream,
    onCancel: requestClose,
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
            : canEditTarget
              ? `Edit connection for ${upstream.name}`
              : upstream.kind === 'vertex_credential'
                ? `${upstream.api_key_access ? 'Replace' : 'Add'} credential for ${upstream.name}`
                : `${missing ? 'Add' : 'Replace'} key for ${upstream.name}`
        }
        description={
          fromWif
            ? 'Workload identity keeps working until you save. Saving removes its settings and stores the credential.'
            : canEditTarget
              ? undefined
              : upstream.kind === 'vertex_credential' &&
                  !upstream.api_key_access
                ? 'Requests use this credential once you save it.'
                : missing
                  ? 'This upstream is not serving now. It takes requests once you save a key.'
                  : 'The current connection keeps working until you save.'
        }
        steps={vertex.rail}
        activeIndex={vertex.activeIndex}
        stepKey={vertex.activeIndex}
        footer={vertex.footer}
        busy={vertex.busy}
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
  onClose: () => void;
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

  const [oauthName, setOauthName] = useState('');
  // Base URL is a rare need: hidden behind "Use a custom endpoint", as in the
  // API-key flow. Anthropic itself (or an empty field) is the default.
  const [oauthEndpointOpen, setOauthEndpointOpen] = useState(false);
  const [oauthBaseUrl, setOauthBaseUrl] = useState('');
  const finishCreate = async (created: Upstream) => {
    guard.release();
    await onCreated(created);
    onClose();
  };
  const apiKey = useApiKeyConnect({
    replace: null,
    provider,
    onCancel: () => requestClose(),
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
    onCancel: () => requestClose(),
    onBackToKind: lockKindForLink ? undefined : () => setStep('kind'),
    onDone: finishCreate,
  });
  const wif = useWifConnect({
    replace: null,
    provider,
    initialIdentityId: initialWifIdentityId,
    enabled: step === 'wif',
    onCancel: () => requestClose(),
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
  const busy =
    session.completing || saving || apiKey.busy || vertex.busy || wif.busy;
  const draftExpired =
    isCreate && step === 'finish' && session.phase === 'expired';
  const needsDiscardConfirm =
    isCreate && step === 'finish' && outcome !== null && !draftExpired;

  const usesPaste =
    provider !== 'xai' &&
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
    dirty:
      needsDiscardConfirm ||
      (step === 'apikey' && apiKey.dirty) ||
      (step === 'vertex' && vertex.dirty) ||
      (step === 'wif' && wif.dirty),
  });
  const requestClose = () => {
    if (!busy) guard.guardClose(onClose);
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
    if (!draft) return;
    try {
      const customBase =
        oauthEndpointOpen && !isDefaultProviderEndpoint(kind, oauthBaseUrl)
          ? oauthBaseUrl.trim()
          : null;
      const created = await createFromDraft.mutateAsync({
        state_token: draft.state_token,
        name: oauthName.trim() || draft.suggested_name,
        // Anthropic itself is the default, never stored as a custom value.
        ...(customBase ? { base_url: customBase } : {}),
      });
      toast.success(`${created.name} added`);
      await finishCreate(created);
    } catch {
      // The shared MutationCache owns the error toast; stay on the step.
    }
  };

  const title = isCreate
    ? initialWifIdentityId || initialCredentialMode === 'wif'
      ? 'Add upstream with workload identity'
      : 'Add upstream'
    : `${firstConnect ? 'Connect' : 'Reconnect'} ${upstream.name}`;
  const { byId } = useUpstreamStates();
  // Only what the API proves: "Not serving" is a fault's own stated effect.
  const notServing = upstream
    ? byId
        .get(upstream.id)
        ?.faults.some((fault) => fault.effect?.startsWith('Not serving'))
    : false;
  const description = isCreate
    ? undefined
    : step === 'finish'
      ? undefined
      : firstConnect
        ? `Sign in with the ${PROVIDER_LABELS[provider]} account this upstream should use.`
        : notServing
          ? 'This upstream is not serving now. It takes requests again once you finish signing in.'
          : 'The current sign-in stays in use until you finish.';
  const wizardStepKey =
    step === 'wif'
      ? `${step}:${wif.stepKey}`
      : `${step}:${stepIndex}:${rail[stepIndex]?.title ?? ''}`;

  // Back and Cancel are sibling actions: same variant and size.
  const backButton = (to: StepId) => (
    <Button className="mr-auto" disabled={busy} onClick={() => setStep(to)}>
      Back
    </Button>
  );
  const cancelButton = (
    <Button disabled={busy} onClick={requestClose}>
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
          disabled={!oauthName.trim()}
          onClick={() => void saveOauth()}
        >
          {createFromDraft.isPending ? 'Adding…' : 'Add upstream'}
        </Button>
      </>
    );
  } else {
    footer = (
      <Button variant="primary" autoFocus onClick={onClose}>
        Done
      </Button>
    );
  }

  return (
    <>
      <WizardDialog
        title={title}
        description={description}
        steps={rail}
        activeIndex={stepIndex}
        stepKey={wizardStepKey}
        status={step === 'wif' ? wif.statusSlot : undefined}
        footer={footer}
        busy={busy}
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
            wifIdentityId={initialWifIdentityId}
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
                    Sign in with a ChatGPT Plus, Pro, or Team account.
                  </p>
                  <BrowserSignInPanel
                    session={session}
                    onOpened={() => setStep('paste')}
                  />
                </>
              ) : (
                <>
                  <p className="max-w-[65ch] text-body text-text-muted">
                    Sign in with a ChatGPT Plus, Pro, or Team account. Open the
                    verification page and enter the one-time code below.
                  </p>
                  <DeviceCodePanel session={session} />
                </>
              )
            ) : provider === 'xai' ? (
              <>
                <p className="max-w-[65ch] text-body text-text-muted">
                  Open the verification page and enter the one-time code below
                  to connect your Grok subscription.
                </p>
                <DeviceCodePanel session={session} label="Sign in with Grok" />
              </>
            ) : provider === 'gemini' ? (
              <>
                <p className="max-w-[65ch] text-body text-text-muted">
                  Sign in with the Google account that has the AI Pro or Ultra
                  plan. Google asks you to approve Antigravity.
                </p>
                <BrowserSignInPanel
                  session={session}
                  onOpened={() => setStep('paste')}
                />
              </>
            ) : (
              <>
                <p className="max-w-[65ch] text-body text-text-muted">
                  A new Claude tab opens and asks you to approve access. Then it
                  shows a code: copy it and bring it back here.
                </p>
                <div className="flex flex-col items-start gap-2.5">
                  <SignInLink
                    session={session}
                    className="w-full sm:w-auto"
                    onOpened={() => setStep('paste')}
                  />
                  <SdkButton
                    type="button"
                    onClick={() => setStep('paste')}
                    className={QUIET_LINK_CLASS}
                  >
                    I already have a code
                  </SdkButton>
                </div>
                <WhatYouWillSee />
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
                  ? "After you approve, the tab lands on a page that won't load (localhost:1455). Copy the full address from that tab's address bar and paste it here."
                  : provider === 'gemini'
                    ? "After you approve, the tab lands on a page that won't load (localhost:51121). Copy the full address from that tab's address bar and paste it here. A bare authorization code also works."
                    : 'Paste the code you copied. The whole page address works too.'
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
            />
            {session.phase === 'expired' ? (
              <Button
                className="self-start"
                onClick={() => {
                  void session.restart();
                  setStep('signin');
                }}
              >
                Sign in again
              </Button>
            ) : session.authorizeUrl ? (
              <a
                href={session.authorizeUrl}
                target="_blank"
                rel="noopener noreferrer"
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
                subtitle="Check that this is the right account, then name the upstream."
              />
              <AccountCard
                account={outcome.account}
                provider={provider}
                tone="ok"
                label="Connected account"
              />
              <TokenLifetimeNote outcome={outcome} />
              <Field label="Upstream name">
                <Input
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  value={oauthName}
                  autoFocus
                  disabled={saving}
                  onChange={(e) => setOauthName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && oauthName.trim()) void saveOauth();
                  }}
                />
              </Field>
              <CustomEndpointDisclosure
                open={oauthEndpointOpen}
                value={oauthBaseUrl}
                busy={saving}
                hint={`Requests go here instead of ${PROVIDER_LABELS[provider]}.`}
                onOpen={() => {
                  setOauthBaseUrl('');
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
                  This sign-in expired before the upstream was added. Sign in
                  again to continue. It only takes a moment.
                </Notice>
              ) : session.remainingMs < 300_000 ? (
                <p className="text-body-sm text-warn-text tabular-nums">
                  Add the upstream within {formatRemaining(session.remainingMs)}
                  . The sign-in expires after that.
                </p>
              ) : null}
              <AddedNote />
            </div>
          ) : (
            <div className="flex flex-col gap-4">
              <SuccessHeader
                title={firstConnect ? 'Connected' : 'Reconnected'}
                subtitle={`${upstream.name} is signed in again.`}
              />
              {outcome.verdict !== 'different' && outcome.account ? (
                <AccountCard
                  account={outcome.account}
                  provider={outcome.provider}
                  tone="ok"
                  label="Now"
                />
              ) : null}
              <IdentityVerdictNotice outcome={outcome} />
              <TokenLifetimeNote outcome={outcome} />
              <NextNote title="What happens next">
                {upstream.enabled
                  ? `${upstream.name} takes requests with this sign-in from now on.`
                  : `${upstream.name} is still turned off. Turn it on to send requests to it.`}
              </NextNote>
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
              <SessionTimer session={session} />
              {step === 'signin' && provider === 'anthropic' ? (
                <CopyLinkButton authorizeUrl={session.authorizeUrl} />
              ) : null}
            </div>
            <SessionStartError session={session} />
          </div>
        ) : null}
      </WizardDialog>

      <DirtyGuardDialog
        guard={guard}
        description={
          needsDiscardConfirm
            ? `You signed in to a ${PROVIDER_LABELS[provider]} account, but it is not saved as an upstream yet. Closing discards the sign-in.`
            : 'Nothing has been saved yet.'
        }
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

const PROVIDER_CHOICES: Record<
  ProviderFamily,
  { title: string; description: string }
> = {
  anthropic: { title: 'Anthropic', description: 'Claude models' },
  openai: { title: 'OpenAI', description: 'GPT and Codex models' },
  gemini: {
    title: 'Google Gemini',
    description: 'Gemini models, from Google AI or Vertex AI',
  },
  xai: { title: 'xAI', description: 'Grok models' },
};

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
              title={PROVIDER_CHOICES[option].title}
              description={PROVIDER_CHOICES[option].description}
              onClick={() => onSelectProvider(option)}
            />
          ))}
        </ChoiceList>
      )}
    </div>
  );
}

const METHOD_COPY: Record<
  ProviderFamily,
  { subscription: string; apiKey: string; wif?: string }
> = {
  anthropic: {
    subscription: 'Claude Pro or Max. Requests count toward the plan limits.',
    apiKey: 'A key from Anthropic Console, billed by use',
    wif: 'Short-lived tokens from your cluster or cloud, no stored secret',
  },
  openai: {
    subscription:
      'ChatGPT Plus, Pro or Team, through Codex. Requests count toward the plan limits.',
    apiKey: 'A key from OpenAI Platform, billed by use',
    wif: 'Short-lived tokens from your cluster or cloud, no stored secret',
  },
  gemini: {
    subscription:
      'Google AI Pro or Ultra, through Antigravity. Requests count toward the plan limits.',
    apiKey: 'A key from Google AI Studio, billed by use',
    wif: 'Short-lived tokens for Vertex AI or the Gemini API, no stored secret',
  },
  xai: {
    subscription: 'Grok subscription. Requests count toward the plan limits.',
    apiKey: 'A key from xAI Console, billed by use',
  },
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
  const copy = METHOD_COPY[provider];
  const wifKind = wifUpstreamKindForProvider(provider);
  const wifIcon = <Fingerprint className="size-4" strokeWidth={1.75} />;

  return (
    <div className="flex flex-col gap-4">
      <StepHeading
        title={`How should cc-lb sign in to ${PROVIDER_CHOICES[provider].title}?`}
      />
      <ChoiceList legend="Sign-in method">
        {hideSubscription ? null : (
          <ChoiceRow
            icon={<UserRound className="size-4" strokeWidth={1.75} />}
            title="Subscription"
            description={copy.subscription}
            onClick={() =>
              onSelectAndContinue(`${provider}_oauth` as UpstreamKind, 'oauth')
            }
          />
        )}
        <ChoiceRow
          icon={<KeyRound className="size-4" strokeWidth={1.75} />}
          title="API key"
          description={copy.apiKey}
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
        {wifKind && copy.wif ? (
          wifConfigured === false ? (
            <UnavailableWifChoice icon={wifIcon} />
          ) : (
            <ChoiceRow
              icon={wifIcon}
              title="Workload identity"
              badge="Keyless"
              description={copy.wif}
              onClick={() => onSelectAndContinue(wifKind, 'wif')}
            />
          )
        ) : null}
      </ChoiceList>
    </div>
  );
}

// A mock of Claude's post-approval page, drawn in HTML/CSS so it stays crisp
// and theme-matched. It is an illustration, not a control: aria-hidden keeps
// the fake "Copy Code" button out of the accessibility tree.
function WhatYouWillSee() {
  return (
    <div>
      <div className="mb-1.5 text-label text-text-muted">What you will see</div>
      <div
        aria-hidden="true"
        className="max-w-sm overflow-hidden rounded-md surface-raise"
      >
        {/* Miniature browser chrome */}
        <div className="flex items-center gap-2 border-b border-subtle px-2.5 py-1.5">
          <span className="flex gap-1">
            <span className="h-1.5 w-1.5 rounded-full bg-overlay-4" />
            <span className="h-1.5 w-1.5 rounded-full bg-overlay-4" />
            <span className="h-1.5 w-1.5 rounded-full bg-overlay-4" />
          </span>
          <span className="flex-1 truncate rounded-sm bg-overlay-2 px-2 py-0.5 text-caption text-text-faint">
            claude.ai — authentication
          </span>
        </div>
        {/* Miniature callback page */}
        <div className="flex flex-col gap-1.5 p-3">
          <div className="text-label text-text">Authentication code</div>
          <div className="text-caption text-text-faint">
            Paste this into Claude Code
          </div>
          <div className="rounded-sm border border-subtle bg-bg px-2 py-1.5 font-mono text-data text-text-muted">
            aB3x…#eyJ1…
          </div>
          <div className="mt-0.5">
            <span className="inline-flex items-center rounded-sm bg-text px-2 py-1 text-caption font-medium text-bg">
              Copy Code
            </span>
          </div>
        </div>
      </div>
      <p className="mt-1.5 flex items-center gap-1 text-body-sm text-text-muted">
        <CornerUpLeft className="size-3.5" strokeWidth={1.75} />
        Click Copy Code, then come back here
      </p>
    </div>
  );
}
