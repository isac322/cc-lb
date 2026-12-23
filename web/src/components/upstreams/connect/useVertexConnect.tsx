import { Field as SdkField } from '@ui-sdk/react/field';
import { Input } from '@ui-sdk/react/input';
import { Textarea } from '@ui-sdk/react/textarea';
import { KeyRound, UserRound } from 'lucide-react';
import { type ReactNode, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type Upstream,
  type VertexCredentialType,
  VertexCredentialTypeSchema,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  useCreateUpstream,
  useInstallUpstreamApiKey,
  useInstallUpstreamGoogleCredential,
  usePreflightApiKey,
  useUpdateUpstream,
} from '../../../lib/queries';
import {
  formatLocationList,
  parseLocationList,
} from '../../../lib/vertexLocations';
import { FileInput } from '../../ui/NativeControls';
import { Button, cx, Field, INPUT_CLASS } from '../../ui/primitives';
import { FallbackLocationsField } from '../FallbackLocations';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import { ChoiceCard, StepHeading } from './parts';

type VertexConnectMode = 'express' | 'cloud_api_key' | 'credential';
type VertexStep = 'mode' | 'input' | 'finish';

const CREDENTIAL_LABEL: Record<VertexCredentialType, string> = {
  service_account: 'Service account',
  authorized_user: 'Authorized user',
  impersonated_service_account: 'Impersonated service account',
};

export interface VertexConnect {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
}

export function useVertexConnect({
  replace,
  onCancel,
  onBackToKind,
  onDone,
}: {
  replace: Upstream | null;
  onCancel: () => void;
  onBackToKind?: () => void;
  onDone: (upstream: Upstream) => void;
}): VertexConnect {
  const can = useOrdinaryPermission();
  const preflight = usePreflightApiKey();
  const create = useCreateUpstream();
  const updateSpec = useUpdateUpstream({ inlineError: true });
  const installKey = useInstallUpstreamApiKey();
  const installCredential = useInstallUpstreamGoogleCredential();
  const credentialRead = useRef(0);
  const [pickerRevision, setPickerRevision] = useState(0);
  const saveInFlight = useRef(false);
  const [opened] = useState(replace);
  const [savedUpstream, setSavedUpstream] = useState(replace);
  const [saving, setSaving] = useState(false);
  const [reading, setReading] = useState(false);
  const [mode, setMode] = useState<VertexConnectMode>(
    opened?.kind === 'vertex_credential'
      ? 'credential'
      : opened?.vertex?.express
        ? 'express'
        : 'cloud_api_key',
  );
  const [step, setStep] = useState<VertexStep>(opened ? 'input' : 'mode');
  const [key, setKey] = useState('');
  const [credential, setCredential] = useState<{
    raw: string;
    type: VertexCredentialType;
  } | null>(null);
  const [project, setProject] = useState(opened?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    opened?.vertex?.location ?? 'global',
  );
  const [fallbacks, setFallbacks] = useState(() =>
    formatLocationList(opened?.vertex?.fallback_locations),
  );
  const [name, setName] = useState('');
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);

  const busy = preflight.isPending || saving || reading;
  const isExpress = mode === 'express';
  const isCredential = mode === 'credential';
  const revertingFromWif = opened?.credential_mode === 'wif';
  const lockedSpec = savedUpstream !== null;
  const canEditTarget =
    !isExpress &&
    !revertingFromWif &&
    (opened ? can('upstreams:update') : !lockedSpec);
  const canInstall = !opened || can('upstream_credentials:update');
  const parsedKey = key.trim();
  const hasSecret =
    canInstall && (isCredential ? credential !== null : parsedKey !== '');
  const storedTarget = savedUpstream?.vertex;
  const projectId = canEditTarget
    ? project.trim()
    : (storedTarget?.project_id ?? '');
  const region = canEditTarget
    ? location.trim() || 'global'
    : (storedTarget?.location ?? 'global');
  const projectChanged =
    opened !== null && canEditTarget && projectId !== storedTarget?.project_id;
  const locationChanged =
    opened !== null &&
    canEditTarget &&
    region !== (storedTarget?.location ?? 'global');
  const storedFallbacks = formatLocationList(storedTarget?.fallback_locations);
  const fallbackLocations = parseLocationList(
    canEditTarget ? fallbacks : storedFallbacks,
  );
  const fallbackText = formatLocationList(fallbackLocations);
  const fallbacksChanged =
    opened !== null && canEditTarget && fallbackText !== storedFallbacks;
  const targetChanged = projectChanged || locationChanged || fallbacksChanged;
  const saveLabel = revertingFromWif
    ? 'Switch to Google credential'
    : targetChanged
      ? hasSecret
        ? 'Save changes'
        : 'Save settings'
      : isCredential
        ? 'Save credential'
        : 'Save key';
  const rail = revertingFromWif
    ? [{ title: 'Google credential', hint: 'Upload JSON & switch' }]
    : [
        { title: 'Google Cloud', hint: 'Choose a connection' },
        opened && canEditTarget
          ? { title: 'Connection', hint: 'Project and location' }
          : isCredential
            ? { title: 'Credential', hint: 'Add access' }
            : { title: 'API key', hint: 'Add access' },
        {
          title: opened ? saveLabel : 'Name & save',
          hint: 'Confirm the upstream',
        },
      ];
  const target = isExpress
    ? { express: true }
    : { project_id: projectId, location: region };

  const loadCredential = (raw: string) => {
    setReading(false);
    setCredential(null);
    setFieldError(null);
    setRequestError(null);
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      setFieldError('Choose or paste a valid Google credential JSON file.');
      return;
    }
    if (!parsed || typeof parsed !== 'object' || !('type' in parsed)) {
      setFieldError(
        'The Google credential JSON must include a credential type.',
      );
      return;
    }
    const type = VertexCredentialTypeSchema.safeParse(parsed.type);
    if (!type.success) {
      setFieldError('Choose a supported Google credential type.');
      return;
    }
    if (
      !lockedSpec &&
      !project.trim() &&
      'project_id' in parsed &&
      typeof parsed.project_id === 'string'
    ) {
      setProject(parsed.project_id.trim());
    }
    setCredential({ raw, type: type.data });
  };

  const check = async () => {
    if (busy || (canInstall && isCredential && fieldError)) return;
    setRequestError(null);
    setFieldError(null);
    if (
      hasSecret &&
      !isCredential &&
      (parsedKey.startsWith('{') || parsedKey.startsWith('['))
    ) {
      setFieldError('Use a Vertex API key, not credential JSON.');
      return;
    }
    if (!hasSecret && !targetChanged) {
      if (revertingFromWif) {
        setFieldError(
          'Choose or paste the Google credential JSON to switch away from WIF.',
        );
      } else if (opened && canEditTarget) {
        setRequestError(
          'Change the project or locations to save settings without a replacement.',
        );
      } else {
        setFieldError(
          isCredential
            ? 'Choose or paste the Google credential JSON.'
            : 'Enter an API key.',
        );
      }
      return;
    }
    if (!isExpress && !projectId) {
      setRequestError('Enter a project ID.');
      return;
    }
    if (isCredential || !hasSecret) {
      setStep('finish');
      return;
    }
    try {
      const result = await preflight.mutateAsync({
        kind: 'vertex_api_key',
        api_key_value: parsedKey,
        ...target,
        base_url: opened?.base_url ?? undefined,
        api_version: opened?.vertex?.api_version,
      });
      if (result.verdict === 'ok') setStep('finish');
      else {
        const code = result.remediation[0]?.code;
        setRequestError(
          code === 'key_forbidden'
            ? 'Vertex denied this key. Check roles/aiplatform.user and quota-project permissions, then try again.'
            : code === 'probe_unreachable'
              ? 'Could not reach Vertex AI. Try again to check the key.'
              : 'Vertex rejected this key. Check the key, project and location.',
        );
      }
    } catch (error) {
      setRequestError(
        error instanceof Error
          ? error.message
          : 'The key could not be checked.',
      );
    }
  };

  const save = async () => {
    if (busy || saveInFlight.current || (!targetChanged && !hasSecret)) return;
    saveInFlight.current = true;
    setSaving(true);
    setRequestError(null);
    try {
      let upstream = savedUpstream;
      if (!upstream) {
        upstream = await create.mutateAsync({
          name:
            name.trim() ||
            (isCredential ? 'Vertex credential' : 'Vertex API key'),
          kind: isCredential ? 'vertex_credential' : 'vertex_api_key',
          ...target,
          ...(!isExpress && fallbackLocations.length > 0
            ? { fallback_locations: fallbackLocations }
            : {}),
          ...(isCredential ? { vertex_credential_type: credential?.type } : {}),
        });
        setSavedUpstream(upstream);
      } else if (targetChanged) {
        // The install route checks the replacement against the saved target.
        // Don't probe the old credential first when a replacement follows.
        upstream = await updateSpec.mutateAsync({
          id: upstream.id,
          spec_revision: upstream.spec_revision,
          body: {
            ...(projectChanged ? { project_id: projectId } : {}),
            ...(locationChanged ? { location: region } : {}),
            ...(fallbacksChanged
              ? { fallback_locations: fallbackLocations }
              : {}),
            skip_preflight: hasSecret || undefined,
          },
        });
        setSavedUpstream(upstream);
      }

      let result = upstream;
      if (hasSecret) {
        result =
          isCredential && credential
            ? await installCredential.mutateAsync({
                id: upstream.id,
                spec_revision: upstream.spec_revision,
                body: {
                  google_credential: credential.raw,
                  vertex_credential_type: credential.type,
                },
              })
            : await installKey.mutateAsync({
                id: upstream.id,
                spec_revision: upstream.spec_revision,
                body: { api_key_value: parsedKey },
              });
      }
      toast.success(`${result.name} ${opened ? 'updated' : 'added'}`);
      onDone(result);
    } catch (error) {
      setRequestError(
        isStaleRevision(error)
          ? STALE_EDITOR_MESSAGE
          : error instanceof Error
            ? error.message
            : 'The upstream could not be saved.',
      );
    } finally {
      saveInFlight.current = false;
      setSaving(false);
    }
  };

  const requestNotice = requestError ? (
    <p role="alert" className="text-caption text-danger-text">
      {requestError}
    </p>
  ) : null;

  let body: ReactNode;
  if (step === 'mode') {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title="Connect Google Cloud"
          subtitle="Use Vertex AI through the Gemini-compatible API."
        />
        <fieldset className="flex flex-col gap-2">
          <legend className="sr-only">Google Cloud connection</legend>
          <ChoiceCard
            selected={mode === 'express'}
            icon={<KeyRound className="w-4 h-4" />}
            title="Express key"
            description="Generate and count content only."
            onClick={() => {
              setMode('express');
              setFieldError(null);
              setStep('input');
            }}
          />
          <ChoiceCard
            selected={mode === 'cloud_api_key'}
            icon={<KeyRound className="w-4 h-4" />}
            title="Cloud API key"
            description="A project-bound key for generation, streaming, and token counting."
            onClick={() => {
              setMode('cloud_api_key');
              setFieldError(null);
              setStep('input');
            }}
          />
          <ChoiceCard
            selected={isCredential}
            icon={<UserRound className="w-4 h-4" />}
            title="Credential file"
            description="A Google credential for Vertex generation, caching, model discovery, and Live."
            onClick={() => {
              setMode('credential');
              setFieldError(null);
              setStep('input');
            }}
          />
        </fieldset>
      </div>
    );
  } else if (step === 'finish') {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title={
            targetChanged
              ? 'Review changes'
              : opened
                ? saveLabel
                : 'Name & save'
          }
          subtitle={
            targetChanged
              ? hasSecret
                ? 'cc-lb saves the target before installing the replacement.'
                : undefined
              : isCredential
                ? 'cc-lb checks the credential before installing it.'
                : 'Vertex preflight passed.'
          }
        />
        {targetChanged ? (
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-body-sm">
            <dt className="text-text-muted">Project ID</dt>
            <dd className="wrap-anywhere font-mono text-data">{projectId}</dd>
            <dt className="text-text-muted">Location</dt>
            <dd className="wrap-anywhere font-mono text-data">{region}</dd>
            {fallbacksChanged || fallbackText ? (
              <>
                <dt className="text-text-muted">Fallback locations</dt>
                <dd className="wrap-anywhere font-mono text-data">
                  {fallbackText || 'None'}
                </dd>
              </>
            ) : null}
          </dl>
        ) : null}
        {!opened ? (
          <Field label="Upstream name">
            <Input
              className={INPUT_CLASS}
              value={name}
              readOnly={lockedSpec || busy}
              autoFocus
              onChange={(event) => setName(event.target.value)}
            />
          </Field>
        ) : null}
        {savedUpstream && savedUpstream !== opened && requestError ? (
          <p className="text-body-sm text-text-muted">
            {opened
              ? `Settings saved. The ${isCredential ? 'credential' : 'key'} replacement could not be confirmed.`
              : `Upstream created. Retry installing its ${isCredential ? 'credential' : 'key'} here or from the upstream page.`}
          </p>
        ) : null}
        {requestNotice}
      </div>
    );
  } else {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title={
            !canInstall
              ? 'Project and location'
              : opened && canEditTarget
                ? 'Edit connection'
                : isCredential
                  ? 'Add a Google credential'
                  : isExpress
                    ? 'Add Express key'
                    : 'Add Cloud API key'
          }
        />
        {!canInstall ? null : isCredential ? (
          <Field
            label="Credential JSON"
            hint={
              opened && canEditTarget
                ? 'Leave blank to keep the current credential. Credentials are stored encrypted.'
                : 'Stored encrypted. cc-lb never shows its contents.'
            }
            error={fieldError ?? undefined}
          >
            <FileInput
              accept=".json,application/json"
              aria-label="Credential JSON file"
              data-agent-secret
              key={pickerRevision}
              disabled={busy}
              name="vertex-credential"
              onFile={(file) => {
                setCredential(null);
                setFieldError(null);
                setReading(true);
                const version = ++credentialRead.current;
                const reader = new FileReader();
                reader.onload = () => {
                  if (credentialRead.current === version)
                    loadCredential(String(reader.result ?? ''));
                };
                reader.onerror = () => {
                  if (credentialRead.current === version) {
                    setReading(false);
                    setFieldError('Could not read the credential file.');
                  }
                };
                reader.readAsText(file);
              }}
            />
            {/* Keep the outer label bound to the file picker. */}
            <SdkField className="contents">
              <Textarea
                className={cx(INPUT_CLASS, 'mt-2 min-h-24 font-mono text-data')}
                aria-label="Paste credential JSON"
                data-agent-secret
                placeholder="Paste the JSON; its contents stay hidden"
                readOnly
                value=""
                onPaste={(event) => {
                  event.preventDefault();
                  if (busy) return;
                  credentialRead.current += 1;
                  loadCredential(event.clipboardData.getData('text'));
                }}
              />
            </SdkField>
            {credential ? (
              <p className="mt-1 text-caption text-text-muted">
                Credential loaded: {CREDENTIAL_LABEL[credential.type]}
              </p>
            ) : null}
            {opened && canEditTarget && (credential || fieldError) ? (
              <Button
                size="sm"
                variant="ghost"
                disabled={busy}
                onClick={() => {
                  // Reset the SDK selection and the native FileList together.
                  setPickerRevision((previous) => previous + 1);
                  setCredential(null);
                  setFieldError(null);
                }}
              >
                Discard selection
              </Button>
            ) : null}
          </Field>
        ) : (
          <Field
            label="API key"
            hint={
              opened && canEditTarget
                ? 'Leave blank to keep the current key.'
                : undefined
            }
            error={fieldError ?? undefined}
          >
            <Input
              className={INPUT_CLASS}
              type="password"
              value={key}
              readOnly={busy}
              autoFocus
              onChange={(event) => {
                setKey(event.target.value);
                setFieldError(null);
              }}
            />
          </Field>
        )}
        {revertingFromWif ? (
          <div className="well p-3">
            <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-body-sm">
              {opened?.wif_config?.identity_id ? (
                <>
                  <dt className="text-text-muted">Current WIF</dt>
                  <dd className="break-all font-mono text-data text-text">
                    {opened.wif_config.identity_id}
                  </dd>
                </>
              ) : null}
              <dt className="text-text-muted">Project ID</dt>
              <dd className="break-all font-mono text-data text-text">
                {projectId || '—'}
              </dd>
              <dt className="text-text-muted">Location</dt>
              <dd className="break-all font-mono text-data text-text">
                {region}
              </dd>
              {fallbackText ? (
                <>
                  <dt className="text-text-muted">Fallback locations</dt>
                  <dd className="break-all font-mono text-data text-text">
                    {fallbackText}
                  </dd>
                </>
              ) : null}
            </dl>
          </div>
        ) : !isExpress ? (
          <>
            <Field label="Project ID">
              <Input
                className={INPUT_CLASS}
                value={canEditTarget ? project : projectId}
                readOnly={!canEditTarget || busy}
                onChange={(event) => setProject(event.target.value)}
              />
            </Field>
            <Field label="Location" hint="Defaults to global.">
              <Input
                className={INPUT_CLASS}
                value={canEditTarget ? location : region}
                readOnly={!canEditTarget || busy}
                onChange={(event) => setLocation(event.target.value)}
              />
            </Field>
            {canEditTarget || fallbackText ? (
              <FallbackLocationsField
                value={canEditTarget ? fallbacks : fallbackText}
                onChange={setFallbacks}
                customBaseUrl={Boolean(opened?.base_url)}
                readOnly={!canEditTarget || busy}
              />
            ) : null}
          </>
        ) : null}
        {requestNotice}
      </div>
    );
  }

  return {
    rail,
    activeIndex: revertingFromWif
      ? 0
      : step === 'mode'
        ? 0
        : step === 'input'
          ? 1
          : 2,
    body,
    footer: (
      <>
        {!revertingFromWif && step === 'finish' ? (
          <Button
            className="mr-auto"
            disabled={busy}
            onClick={() => {
              setRequestError(null);
              setStep('input');
            }}
          >
            Back
          </Button>
        ) : !revertingFromWif && step === 'input' && !lockedSpec ? (
          <Button
            className="mr-auto"
            disabled={busy}
            onClick={() => {
              setRequestError(null);
              setStep('mode');
            }}
          >
            Back
          </Button>
        ) : !revertingFromWif && step === 'mode' && !opened && onBackToKind ? (
          <Button className="mr-auto" disabled={busy} onClick={onBackToKind}>
            Back
          </Button>
        ) : null}
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        {step !== 'mode' ? (
          <Button
            variant="primary"
            loading={busy}
            disabled={revertingFromWif && !credential}
            onClick={() => {
              if (revertingFromWif) void save();
              else if (step === 'input') void check();
              else void save();
            }}
          >
            {revertingFromWif
              ? saveLabel
              : step === 'finish'
                ? opened
                  ? saveLabel
                  : 'Add upstream'
                : 'Continue'}
          </Button>
        ) : null}
      </>
    ),
    busy,
  };
}
