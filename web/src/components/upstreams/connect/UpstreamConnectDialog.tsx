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
import {
  isDefaultProviderEndpoint,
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
import { ProviderLogo } from '../../ui/ProviderLogo';
import {
  Button,
  ConfirmDialog,
  cx,
  Field,
  INPUT_CLASS,
  Modal,
  Notice,
} from '../../ui/primitives';
import { apiKeyUsable } from '../ApiKeyNotice';
import {
  AccountCard,
  BrowserSignInPanel,
  ChoiceCard,
  CodePasteField,
  CopyLinkButton,
  CustomEndpointDisclosure,
  DeviceCodePanel,
  IdentityVerdictNotice,
  oauthNameSuggestion,
  SessionStartError,
  SessionTimer,
  SignInLink,
  StepHeading,
  SuccessHeader,
  TokenLifetimeNote,
  WizardBody,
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
  const wif = useWifConnect({
    replace: upstream,
    provider: providerOf(upstream.kind),
    onCancel: onClose,
    onDone: onClose,
  });
  return (
    <Modal
      open
      onOpenChange={(next) => {
        if (!next && !wif.busy) onClose();
      }}
      title={
        isEditWif
          ? `Edit WIF for ${upstream.name}`
          : `Switch ${upstream.name} to WIF`
      }
      description={
        isEditWif
          ? 'The current WIF configuration stays active until you save.'
          : 'Saving deletes the stored secret once verified.'
      }
      size="lg"
      layout={isEditWif ? 'auto' : 'wizard'}
      preventDismiss={wif.busy}
      footer={wif.footer}
    >
      {isEditWif ? (
        <div className="flex flex-col gap-3">
          {wif.body}
          {wif.statusSlot ? (
            <div
              data-slot="wizard-status-slot"
              className="max-h-36 md:max-h-64 overflow-y-auto pt-2 border-t border-subtle"
            >
              {wif.statusSlot}
            </div>
          ) : null}
        </div>
      ) : (
        <WizardBody
          steps={wif.rail}
          activeIndex={wif.activeIndex}
          stepKey={wif.stepKey}
          statusSlot={wif.statusSlot}
          hideRail={wif.hideRail}
        >
          {wif.body}
        </WizardBody>
      )}
    </Modal>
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
  const apiKey = useApiKeyConnect({
    replace: upstream,
    onCancel: onClose,
    onDone: onClose,
  });
  return (
    <Modal
      open
      onOpenChange={(next) => {
        if (!next && !apiKey.busy) onClose();
      }}
      title={
        fromWif
          ? `Switch ${upstream.name} to API key`
          : `Replace key for ${upstream.name}`
      }
      description={
        fromWif
          ? 'Saving removes the WIF configuration and stores the API key.'
          : apiKeyUsable(upstream.api_key_access ?? null)
            ? 'The current key keeps working until you save.'
            : 'Requests use the new key once you save.'
      }
      size="lg"
      layout="wizard"
      preventDismiss={apiKey.busy}
      footer={apiKey.footer}
    >
      <WizardBody
        steps={apiKey.rail}
        activeIndex={apiKey.activeIndex}
        stepKey={apiKey.rail[apiKey.activeIndex]?.title ?? apiKey.activeIndex}
      >
        {apiKey.body}
      </WizardBody>
    </Modal>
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
  const vertex = useVertexConnect({
    replace: upstream,
    onCancel: onClose,
    onDone: onClose,
  });
  return (
    <Modal
      open
      onOpenChange={(next) => {
        if (!next && !vertex.busy) onClose();
      }}
      title={
        fromWif
          ? `Switch ${upstream.name} to Google credential`
          : canEditTarget
            ? `Edit connection for ${upstream.name}`
            : upstream.kind === 'vertex_credential'
              ? `${upstream.api_key_access ? 'Replace' : 'Install'} credential for ${upstream.name}`
              : `Replace key for ${upstream.name}`
      }
      description={
        fromWif
          ? 'Saving removes the WIF configuration and stores the Google credential.'
          : canEditTarget
            ? undefined
            : upstream.kind === 'vertex_credential' && !upstream.api_key_access
              ? 'Requests use this credential once it is installed.'
              : 'The current connection keeps working until you save.'
      }
      size="lg"
      layout="wizard"
      preventDismiss={vertex.busy}
      footer={vertex.footer}
    >
      <WizardBody
        steps={vertex.rail}
        activeIndex={vertex.activeIndex}
        stepKey={vertex.activeIndex}
        hideRail={fromWif}
      >
        {vertex.body}
      </WizardBody>
    </Modal>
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
    isCreate && Boolean(initialWifIdentityId),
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
  const [confirmDiscard, setConfirmDiscard] = useState(false);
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
    onDone: async (created) => {
      await onCreated(created);
      onClose();
    },
  });
  const vertex = useVertexConnect({
    replace: null,
    onCancel: () => requestClose(),
    onBackToKind: lockKindForLink ? undefined : () => setStep('kind'),
    onDone: async (created) => {
      await onCreated(created);
      onClose();
    },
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
    onDone: async (created) => {
      await onCreated(created);
      onClose();
    },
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
    ? [stepMeta('provider', true, provider), stepMeta('kind', true, provider)]
    : inWifFlow
      ? directWifStart
        ? [...wif.rail]
        : initialWifIdentityId
          ? [stepMeta('provider', true, provider), ...wif.rail]
          : [
              stepMeta('provider', true, provider),
              stepMeta('kind', true, provider),
              ...wif.rail,
            ]
      : inVertexFlow
        ? [
            stepMeta('provider', true, provider),
            stepMeta('kind', true, provider),
            ...vertex.rail,
          ]
        : inApiKeyFlow
          ? [
              stepMeta('provider', true, provider),
              stepMeta('kind', true, provider),
              ...apiKey.rail,
            ]
          : steps.map((id) => stepMeta(id, isCreate, provider));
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

  const requestClose = () => {
    if (busy) return;
    if (needsDiscardConfirm) {
      setConfirmDiscard(true);
    } else {
      onClose();
    }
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
      await onCreated(created);
      onClose();
    } catch {
      // The shared MutationCache owns the error toast; stay on the step.
    }
  };

  const title = isCreate
    ? initialWifIdentityId || initialCredentialMode === 'wif'
      ? 'New WIF upstream'
      : 'New upstream'
    : `${firstConnect ? 'Connect' : 'Reconnect'} ${upstream.name}`;
  const description = isCreate
    ? undefined
    : step === 'finish'
      ? 'Nothing is saved until you confirm the account.'
      : firstConnect
        ? `Sign in with the ${PROVIDER_LABELS[provider]} account this upstream should use.`
        : !usesPaste
          ? 'The current connection keeps working until you finish signing in.'
          : 'The current connection keeps working until you paste the new code.';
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
      <Modal
        open
        onOpenChange={(next) => {
          if (!next) requestClose();
        }}
        title={title}
        description={description}
        size="lg"
        layout="wizard"
        preventDismiss={busy}
        footer={footer}
      >
        <WizardBody
          steps={rail}
          activeIndex={stepIndex}
          stepKey={wizardStepKey}
          statusSlot={step === 'wif' ? wif.statusSlot : undefined}
          hideRail={step === 'wif' && (wif.hideRail || rail.length <= 1)}
        >
          {linkFromUpstream ? (
            <Notice tone="info" className="mb-4" role="status">
              Will link to{' '}
              <span className="font-medium text-text">
                {linkFromUpstream.name}
              </span>{' '}
              once created.
            </Notice>
          ) : null}
          {step === 'provider' ? (
            <ProviderStep
              provider={provider}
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
              kind={kind}
              credentialMode={credentialMode}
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
                <div className="flex flex-col gap-1.5">
                  <AccountCard
                    account={previousAccount}
                    provider={provider}
                    label="Sign in as"
                  />
                  <p className="text-body-sm text-text-muted">
                    Check that the browser account matches this upstream.
                  </p>
                </div>
              ) : null}
              {provider === 'openai' ? (
                session.flow === 'paste_code' ? (
                  <>
                    <p className="text-body-sm text-text-muted">
                      Sign in with a ChatGPT Plus, Pro, or Team account.
                    </p>
                    <BrowserSignInPanel
                      session={session}
                      onOpened={() => setStep('paste')}
                    />
                  </>
                ) : (
                  <>
                    <p className="text-body-sm text-text-muted">
                      Sign in with a ChatGPT Plus, Pro, or Team account. Open
                      the verification page and enter the one-time code below.
                    </p>
                    <DeviceCodePanel session={session} />
                  </>
                )
              ) : provider === 'xai' ? (
                <>
                  <p className="text-body-sm text-text-muted">
                    Open the verification page and enter the one-time code below
                    to connect your Grok subscription.
                  </p>
                  <DeviceCodePanel
                    session={session}
                    label="Sign in with Grok"
                  />
                </>
              ) : provider === 'muse' ? (
                <>
                  <p className="text-body-sm text-text-muted">
                    Open the verification page and enter the one-time code below
                    to connect your Muse Code subscription. Meta limits it to
                    requests from Muse Code; other clients need an API key.
                  </p>
                  <DeviceCodePanel
                    session={session}
                    label="Sign in with Meta"
                  />
                </>
              ) : provider === 'gemini' ? (
                <>
                  <p className="text-body-sm text-text-muted">
                    Sign in with your Google account to connect Antigravity.
                  </p>
                  <BrowserSignInPanel
                    session={session}
                    onOpened={() => setStep('paste')}
                  />
                </>
              ) : (
                <>
                  <p className="text-body-sm text-text-muted">
                    A new Claude tab opens and asks you to approve access. When
                    it finishes it shows a code — that code is how cc-lb proves
                    the sign-in.
                  </p>
                  <div className="flex flex-col items-start gap-2.5">
                    <SignInLink
                      session={session}
                      size="lg"
                      className="w-full sm:w-auto"
                      onOpened={() => setStep('paste')}
                    />
                    <SdkButton
                      type="button"
                      onClick={() => setStep('paste')}
                      className="text-caption text-text-faint underline underline-offset-2 hover:text-text max-md:min-h-10"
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
                      : 'Paste what you copied — the code, or the whole page address both work.'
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
                  size="sm"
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
                  className="inline-flex w-fit items-center gap-1 text-caption text-text-faint underline underline-offset-2 hover:text-text"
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
                      if (e.key === 'Enter' && oauthName.trim())
                        void saveOauth();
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
                    again to continue — it only takes a moment.
                  </Notice>
                ) : session.remainingMs < 300_000 ? (
                  <p className="text-body-sm text-warn-text tabular-nums">
                    Add the upstream within{' '}
                    {formatRemaining(session.remainingMs)} — the sign-in expires
                    after that.
                  </p>
                ) : null}
              </div>
            ) : (
              <div className="flex flex-col gap-4">
                <SuccessHeader
                  title={firstConnect ? 'Connected' : 'Reconnected'}
                  subtitle={`${upstream.name} is signed in with a fresh credential.`}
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
        </WizardBody>
      </Modal>

      <ConfirmDialog
        open={confirmDiscard}
        onOpenChange={setConfirmDiscard}
        title="Discard this connection?"
        description={`You already authorized a ${PROVIDER_LABELS[provider]} account, but it has not been saved as an upstream yet. Closing now discards it.`}
        confirmLabel="Discard"
        destructive
        onConfirm={onClose}
      />
    </>
  );
}

function stepMeta(
  id: Exclude<StepId, 'apikey' | 'wif'>,
  isCreate: boolean,
  provider: ProviderFamily,
): { title: string; hint: string } {
  switch (id) {
    case 'provider':
      return { title: 'Provider', hint: 'Choose a provider' };
    case 'kind':
      return { title: 'Connect', hint: 'Choose a credential type' };
    case 'vertex':
      return { title: 'Google Cloud', hint: 'Add access' };
    case 'signin':
      return {
        title: 'Sign in',
        hint: `Approve access in a ${
          provider === 'openai'
            ? 'ChatGPT'
            : provider === 'gemini'
              ? 'Google'
              : provider === 'xai'
                ? 'Grok'
                : provider === 'muse'
                  ? 'Meta'
                  : 'Claude'
        } tab`,
      };
    case 'paste':
      return { title: 'Paste code', hint: 'Bring the code back here' };
    case 'finish':
      return isCreate
        ? { title: 'Name & save', hint: 'Confirm the account' }
        : { title: 'Done', hint: 'Confirm the account' };
  }
}

function ProviderStep({
  provider,
  wifIdentityId,
  loading = false,
  allowedProviders,
  onSelectProvider,
}: {
  provider: ProviderFamily;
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
        title="Choose provider"
        subtitle={
          wifIdentityId
            ? `Choose which provider to bind with workload identity ${wifIdentityId}.`
            : 'Add an upstream from any supported provider.'
        }
      />
      {wifIdentityId ? (
        <div className="well px-3 py-2 text-caption text-text-muted">
          Bound identity:{' '}
          <span className="font-mono text-data text-text">{wifIdentityId}</span>
        </div>
      ) : null}
      {loading ? (
        <div className="flex flex-col gap-2">
          <div className="h-12 w-full rounded-sm bg-overlay-2 animate-pulse" />
          <div className="h-12 w-full rounded-sm bg-overlay-2 animate-pulse" />
        </div>
      ) : (
        <fieldset className="flex flex-col gap-2">
          <legend className="sr-only">Provider</legend>
          {options.map((option) => (
            <ChoiceCard
              key={option}
              selected={provider === option}
              icon={
                <ProviderLogo
                  provider={option}
                  size={20}
                  className="shrink-0 text-text-muted"
                />
              }
              title={
                option === 'gemini' ? 'Google Gemini' : PROVIDER_LABELS[option]
              }
              onClick={() => onSelectProvider(option)}
            />
          ))}
        </fieldset>
      )}
    </div>
  );
}

function KindStep({
  provider,
  kind,
  credentialMode,
  hideSubscription = false,
  wifConfigured,
  onSelectAndContinue,
}: {
  provider: ProviderFamily;
  kind: UpstreamKind;
  credentialMode: CredentialMode;
  hideSubscription?: boolean;
  wifConfigured?: boolean;
  onSelectAndContinue: (kind: UpstreamKind, mode: CredentialMode) => void;
}) {
  const descriptions: Record<
    ProviderFamily,
    {
      subscription: string;
      apiKey: string;
      googleCloud: string;
      wif?: string;
    }
  > = {
    anthropic: {
      subscription: 'Claude Pro/Max',
      apiKey: 'Anthropic Console',
      googleCloud: 'Not available for Anthropic',
      wif: 'Short-lived tokens from your cluster or cloud',
    },
    openai: {
      subscription: 'ChatGPT Plus/Pro/Team via Codex',
      apiKey: 'OpenAI Platform',
      googleCloud: 'Not available for OpenAI',
      wif: 'Short-lived tokens from your cluster or cloud',
    },
    gemini: {
      subscription: 'Google AI Pro/Ultra via Gemini/Antigravity',
      apiKey: 'Google AI Studio',
      googleCloud: 'Vertex AI Cloud and Express',
      wif: 'Vertex AI or Gemini Direct API via STS or metadata',
    },
    xai: {
      subscription: 'Grok subscription sign-in',
      apiKey: 'xAI Console',
      googleCloud: 'Not available for xAI',
    },
    muse: {
      subscription: 'Muse Code subscription, for Muse Code only',
      apiKey: 'Meta Model API',
      googleCloud: 'Not available for Muse',
    },
  };
  const wifKind = wifUpstreamKindForProvider(provider);
  const wifNotConfigured = wifConfigured === false;

  return (
    <div className="flex flex-col gap-4">
      <StepHeading title="How to connect" />
      <div className="flex flex-col gap-2">
        {hideSubscription ? null : (
          <ChoiceCard
            selected={
              credentialMode !== 'wif' &&
              upstreamAuthMode(kind) === 'subscription'
            }
            icon={<UserRound className="w-4 h-4" strokeWidth={1.75} />}
            title="Subscription"
            description={descriptions[provider].subscription}
            onClick={() =>
              onSelectAndContinue(`${provider}_oauth` as UpstreamKind, 'oauth')
            }
          />
        )}
        <ChoiceCard
          selected={
            credentialMode !== 'wif' &&
            (provider === 'gemini'
              ? kind === 'gemini_api_key'
              : upstreamAuthMode(kind) === 'api_key')
          }
          icon={<KeyRound className="w-4 h-4" strokeWidth={1.75} />}
          title="API key"
          description={descriptions[provider].apiKey}
          onClick={() =>
            onSelectAndContinue(
              `${provider}_api_key` as UpstreamKind,
              'stored_secret',
            )
          }
        />
        {provider === 'gemini' ? (
          <ChoiceCard
            selected={credentialMode !== 'wif' && kind === 'vertex_api_key'}
            icon={<Cloud className="w-4 h-4" strokeWidth={1.75} />}
            title="Google Cloud"
            description={descriptions.gemini.googleCloud}
            onClick={() =>
              onSelectAndContinue('vertex_api_key', 'stored_secret')
            }
          />
        ) : null}
        {wifKind && descriptions[provider].wif ? (
          <ChoiceCard
            selected={credentialMode === 'wif'}
            icon={<Fingerprint className="w-4 h-4" strokeWidth={1.75} />}
            title="Workload identity (WIF)"
            badge={wifNotConfigured ? 'Not configured' : 'Keyless'}
            badgeTone={wifNotConfigured ? 'neutral' : 'accent'}
            description={
              wifNotConfigured
                ? 'Configure an identity in Settings → Workload identities first.'
                : descriptions[provider].wif
            }
            onClick={() => onSelectAndContinue(wifKind, 'wif')}
          />
        ) : null}
      </div>
    </div>
  );
}

// A mock of Claude's post-approval page, drawn in HTML/CSS so it stays crisp
// and theme-matched. It is an illustration, not a control: aria-hidden keeps
// the fake "Copy Code" button out of the accessibility tree.
function WhatYouWillSee() {
  return (
    <div>
      <div className="mb-1.5 text-label text-text-muted">What you'll see</div>
      <div
        aria-hidden="true"
        className="overflow-hidden rounded-sm border border-subtle bg-overlay-1"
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
      <p className="mt-1.5 flex items-center gap-1 text-caption text-text-muted">
        <CornerUpLeft className="w-3 h-3" strokeWidth={1.75} />
        Click Copy Code, then come back here
      </p>
    </div>
  );
}
