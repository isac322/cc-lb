import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type Upstream,
  WIF_RECONFIGURATION_REQUIRED,
  type WifConfig,
  type WifDeploymentIdentity,
  wifRecheckFailureMessage,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { isStaleRevision } from '../../lib/errors';
import { isMissingCredentialError } from '../../lib/providers';
import {
  useUpdateUpstream,
  useUpstreamCatalog,
  useWifRecheck,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { ValueRow } from '../kit/ValueRow';
import { DetailFacts, DetailSection } from '../ui/DetailPane';
import { Button, cx, Field, INPUT_CLASS, Notice } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import {
  CONNECTION_ANCHOR,
  ConnectionBadge,
  ConnectionProblem,
  useConnectionFault,
} from './ConnectionFault';
import { ANCHOR_CLASS } from './connect/parts';
import { credentialHealth } from './connectionHealth';
import { Fact } from './Fact';
import { fallbackLocationsWords } from './FallbackLocations';
import { STALE_EDITOR_MESSAGE } from './staleRevision';
import { exchangeSummary } from './wifExchange';

function legacySubjectSummary(wif: WifConfig): {
  id: string;
  detail: string;
} | null {
  const src = wif.subject_source;
  if (!src) return null;
  switch (src.kind) {
    case 'file':
      return { id: 'legacy-file', detail: `token file ${src.path}` };
    case 'k8s_token_request':
      return {
        id: 'legacy-k8s',
        detail: `Kubernetes service account ${src.namespace}/${src.service_account}`,
      };
    case 'gcp_metadata':
      return {
        id: 'legacy-gcp',
        detail: `Google metadata server, ${src.service_account ?? 'default'}`,
      };
    case 'aws_sts':
      return {
        id: 'legacy-aws',
        detail: `AWS, region ${src.region ?? 'auto'}`,
      };
    case 'azure_imds':
      return {
        id: 'legacy-azure',
        detail: `Azure managed identity, ${src.resource}`,
      };
    case 'spiffe_socket':
      return {
        id: 'legacy-spiffe',
        detail: `SPIFFE, ${src.spiffe_id ?? 'default SVID'}`,
      };
  }
}

export function WifDetailSection({
  upstream,
  canRecheck = false,
  canSwitchToStoredSecret = false,
  applyErrorOverride,
  endpoint,
  details,
  onEditWif,
  onSwitchToStoredSecret,
  onOpenOpenaiReporting,
}: {
  upstream: Upstream;
  canRecheck?: boolean;
  canSwitchToStoredSecret?: boolean;
  applyErrorOverride?: string | null;
  /** The endpoint row; the page holds its editing state. */
  endpoint: ReactNode;
  details?: ReactNode;
  /** Left out for roles that cannot change credentials. */
  onEditWif: (() => void) | undefined;
  onSwitchToStoredSecret?: () => void;
  /** Opens the unified OpenAI reporting drawer (RPT-3 A). */
  onOpenOpenaiReporting?: () => void;
}) {
  const catalogQ = useUpstreamCatalog(true);
  const identities: readonly WifDeploymentIdentity[] =
    catalogQ?.data?.wif_runtime?.identities ?? [];

  const can = useOrdinaryPermission();
  const canEditScope = can('upstreams:update');
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const [scopeEditing, setScopeEditing] = useState(false);
  const [orgDraft, setOrgDraft] = useState('');
  const [projDraft, setProjDraft] = useState('');
  const [scopeError, setScopeError] = useState<string | null>(null);

  const wif = upstream.wif_config;
  const rawApplyError =
    upstream.status.last_apply_error ?? applyErrorOverride ?? null;
  const missingCred = isMissingCredentialError(rawApplyError) || !wif;
  const applyError = isMissingCredentialError(rawApplyError)
    ? null
    : rawApplyError;
  const matchedIdentity = wif?.identity_id
    ? (identities.find((item) => item.id === wif.identity_id) ?? null)
    : null;
  const legacyStage1 = wif ? legacySubjectSummary(wif) : null;
  const exchange = wif ? exchangeSummary(wif) : null;
  const principal = upstream.wif_principal;
  const recheck = useWifRecheck();
  const checkController = useRef<AbortController | null>(null);
  const [checkMessage, setCheckMessage] = useState<{
    tone: 'ok' | 'error';
    text: string;
  } | null>(null);
  useEffect(() => () => checkController.current?.abort(), []);
  const authBlocked = applyError === WIF_RECONFIGURATION_REQUIRED;
  const showRecheck = canRecheck && !missingCred;

  const isVerified =
    Boolean(principal) || upstream.api_key_access?.verified === true;

  const effectiveOpenaiOrg =
    upstream.openai_org_id ?? upstream.api_key_access?.openai_org_id ?? null;
  const effectiveOpenaiProject =
    upstream.openai_project_id ?? upstream.api_key_access?.project_id ?? null;

  const openScopeEditor = () => {
    setOrgDraft(effectiveOpenaiOrg ?? '');
    setProjDraft(effectiveOpenaiProject ?? '');
    setScopeError(null);
    setScopeEditing(true);
  };

  const saveScope = async () => {
    const nextOrg = orgDraft.trim();
    const nextProj = projDraft.trim();
    const body = {
      ...(nextOrg
        ? { openai_org_id: nextOrg }
        : effectiveOpenaiOrg
          ? { clear_openai_org_id: true }
          : {}),
      ...(nextProj
        ? { project_id: nextProj }
        : effectiveOpenaiProject
          ? { clear_project_id: true }
          : {}),
    };
    setScopeError(null);
    try {
      await updateUpstream.mutateAsync({
        id: upstream.id,
        spec_revision: upstream.spec_revision,
        body,
      });
      toast.success('Reporting scope saved');
      setScopeEditing(false);
    } catch (err) {
      setScopeError(
        isStaleRevision(err)
          ? STALE_EDITOR_MESSAGE
          : err instanceof Error
            ? err.message
            : 'Could not save the reporting scope.',
      );
    }
  };

  const handleRecheck = async () => {
    if (checkController.current) return;
    const controller = new AbortController();
    checkController.current = controller;
    const { signal } = controller;
    setCheckMessage(null);
    try {
      const result = await recheck.mutateAsync({ id: upstream.id, signal });
      if (signal.aborted) return;
      setCheckMessage(
        result === 'ok'
          ? {
              tone: 'ok',
              text: 'Billing is not tested.',
            }
          : { tone: 'error', text: wifRecheckFailureMessage(result) },
      );
    } catch (err) {
      if (signal.aborted) return;
      setCheckMessage({
        tone: 'error',
        text: isStaleRevision(err)
          ? wifRecheckFailureMessage('superseded')
          : err instanceof Error
            ? err.message
            : 'The check failed.',
      });
    } finally {
      checkController.current = null;
    }
  };

  // The header names the identity; its label says more, unless it is gone.
  const identity = !wif?.identity_id
    ? (legacyStage1?.detail ?? 'Not set')
    : matchedIdentity
      ? matchedIdentity.label !== matchedIdentity.id
        ? matchedIdentity.label
        : null
      : catalogQ?.data
        ? 'Missing from the server'
        : null;
  const scopeDirty =
    scopeEditing &&
    (orgDraft.trim() !== (effectiveOpenaiOrg ?? '') ||
      projDraft.trim() !== (effectiveOpenaiProject ?? ''));
  const guard = useDirtyGuard({
    dirty: scopeDirty,
    onDiscard: () => setScopeEditing(false),
    searchKeys: ['selectedId', 'view'],
  });
  const fault = useConnectionFault(upstream);
  const ask = fault?.ask ? `${fault.ask}.` : null;
  const problem = missingCred
    ? onEditWif
      ? null
      : 'Ask someone who can edit upstreams to set it up.'
    : authBlocked
      ? onEditWif
        ? 'Check the identity and its rule, then re-check.'
        : (ask ?? 'The provider refused the token exchange.')
      : applyError
        ? 'cc-lb could not load this upstream with its current settings.'
        : !isVerified
          ? canRecheck
            ? null
            : 'Someone with re-check access can verify it.'
          : null;

  const fallbacks = fallbackLocationsWords(upstream);

  return (
    <DetailSection
      title="Connection"
      titleAddon={
        <ConnectionBadge
          upstream={upstream}
          fault={fault}
          healthy={credentialHealth(upstream, rawApplyError)}
        />
      }
      description={
        principal ? (
          <>
            checked <RelativeTime ts={principal.checked_at_unix_secs * 1000} />
          </>
        ) : undefined
      }
      {...CONNECTION_ANCHOR}
      action={
        <>
          {canSwitchToStoredSecret && onSwitchToStoredSecret ? (
            <Button variant="ghost" onClick={onSwitchToStoredSecret}>
              {upstream.kind === 'vertex_credential'
                ? 'Switch to a Google credential'
                : 'Switch to an API key'}
            </Button>
          ) : null}
          {showRecheck ? (
            <Button
              loading={recheck.isPending}
              onClick={() => void handleRecheck()}
            >
              {recheck.isPending ? 'Checking…' : 'Re-check'}
            </Button>
          ) : null}
          {onEditWif ? (
            <Button
              variant={missingCred || authBlocked ? 'primary' : 'secondary'}
              onClick={onEditWif}
            >
              {missingCred
                ? 'Set up workload identity'
                : 'Edit workload identity'}
            </Button>
          ) : null}
        </>
      }
    >
      <ConnectionProblem>{problem}</ConnectionProblem>
      {checkMessage ? (
        <Notice
          tone={checkMessage.tone === 'error' ? 'info' : 'success'}
          role={checkMessage.tone === 'error' ? 'alert' : 'status'}
        >
          {checkMessage.text}
        </Notice>
      ) : null}
      <div>
        <DetailFacts className="pb-4 empty:hidden">
          {identity ? <Fact label="Identity" value={identity} /> : null}
          {principal?.service_account ? (
            <Fact
              label="Service account"
              value={principal.service_account.name}
              note={
                principal.service_account.organization_role
                  ? `role ${principal.service_account.organization_role}`
                  : undefined
              }
            />
          ) : null}
          {upstream.kind === 'vertex_credential' && upstream.vertex ? (
            <>
              {upstream.vertex.project_id ? null : (
                <Fact label="Google Cloud project" value="Not set" />
              )}
              <Fact
                label="Location"
                value={upstream.vertex.location ?? 'global'}
              />
              {fallbacks ? (
                <Fact
                  label="Fallback locations"
                  value={fallbacks.value}
                  note={fallbacks.note}
                />
              ) : null}
            </>
          ) : null}
          {exchange ? (
            <Fact label="Token exchange" value={exchange.method} />
          ) : null}
        </DetailFacts>
        {upstream.kind === 'openai_api_key' ? (
          <ValueRow
            label="Usage reports cover"
            editLabel="Edit OpenAI reporting scope"
            data-testid="wif-openai-scope"
            onEdit={canEditScope ? openScopeEditor : undefined}
            value={
              effectiveOpenaiOrg || effectiveOpenaiProject ? (
                <span className="font-mono text-[0.8125rem] font-normal">
                  {[effectiveOpenaiOrg, effectiveOpenaiProject]
                    .filter(Boolean)
                    .join(', ')}
                </span>
              ) : (
                'Not set'
              )
            }
            note={
              scopeEditing ? undefined : onOpenOpenaiReporting ? (
                <SdkButton
                  type="button"
                  className={cx(ANCHOR_CLASS, 'rounded-xs')}
                  onClick={onOpenOpenaiReporting}
                >
                  Set the reporting key
                </SdkButton>
              ) : undefined
            }
            editor={
              scopeEditing && canEditScope ? (
                <div className="flex max-w-form flex-col gap-3">
                  <Field label="OpenAI organization ID">
                    <Input
                      className={INPUT_CLASS}
                      placeholder="org-..."
                      spellCheck={false}
                      value={orgDraft}
                      disabled={updateUpstream.isPending}
                      onChange={(e) => setOrgDraft(e.target.value)}
                    />
                  </Field>
                  <Field
                    label="OpenAI project ID"
                    hint="Leave empty to cover the whole organization."
                  >
                    <Input
                      className={INPUT_CLASS}
                      placeholder="proj_..."
                      spellCheck={false}
                      value={projDraft}
                      disabled={updateUpstream.isPending}
                      onChange={(e) => setProjDraft(e.target.value)}
                    />
                  </Field>
                  {scopeError ? (
                    <p role="alert" className="text-body-sm text-danger-text">
                      {scopeError}
                    </p>
                  ) : null}
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      variant="primary"
                      loading={updateUpstream.isPending}
                      disabled={!scopeDirty}
                      data-testid="wif-openai-scope-save"
                      onClick={() => void saveScope()}
                    >
                      Save scope
                    </Button>
                    <Button
                      disabled={updateUpstream.isPending}
                      onClick={() => setScopeEditing(false)}
                    >
                      Cancel
                    </Button>
                  </div>
                </div>
              ) : undefined
            }
          />
        ) : null}
        {endpoint}
        {details}
      </div>
      <DirtyGuardDialog
        guard={guard}
        subject={`the reporting scope of ${upstream.name}`}
      />
    </DetailSection>
  );
}
