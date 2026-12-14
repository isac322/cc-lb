import { RadioGroup } from '@base-ui/react/radio-group';
import { KeyRound, UserRound } from 'lucide-react';
import { type ReactNode, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type Upstream,
  type VertexCredentialType,
  VertexCredentialTypeSchema,
} from '../../../lib/api';
import {
  useCreateUpstream,
  useInstallUpstreamApiKey,
  useInstallUpstreamGoogleCredential,
  usePreflightApiKey,
} from '../../../lib/queries';
import { Button, cx, Field, INPUT_CLASS } from '../../ui/primitives';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import { KindOption, StepHeading } from './parts';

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
  onDone,
}: {
  replace: Upstream | null;
  onCancel: () => void;
  onDone: (upstream: Upstream) => void;
}): VertexConnect {
  const preflight = usePreflightApiKey();
  const create = useCreateUpstream();
  const installKey = useInstallUpstreamApiKey();
  const installCredential = useInstallUpstreamGoogleCredential();
  const createdShell = useRef<Upstream | null>(null);
  const credentialRead = useRef(0);
  const [opened] = useState(replace);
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
  const [name, setName] = useState('');
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);

  const busy =
    preflight.isPending ||
    create.isPending ||
    installKey.isPending ||
    installCredential.isPending;
  const isExpress = mode === 'express';
  const isCredential = mode === 'credential';
  const lockedSpec = opened !== null || createdShell.current !== null;
  const installedType = (opened ?? createdShell.current)?.vertex
    ?.credential_type;
  const saveLabel = isCredential ? 'Save credential' : 'Save key';
  const rail = [
    { title: 'Google Cloud', hint: 'Choose a connection' },
    isCredential
      ? { title: 'Credential', hint: 'Add access' }
      : { title: 'API key', hint: 'Add access' },
    {
      title: opened ? saveLabel : 'Name & save',
      hint: 'Confirm the upstream',
    },
  ];
  const target = isExpress
    ? { express: true }
    : {
        project_id: project.trim(),
        location: location.trim() || 'global',
      };

  const loadCredential = (raw: string) => {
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
    if (installedType && installedType !== type.data) {
      setFieldError(
        `Select a credential of this type: ${CREDENTIAL_LABEL[installedType]}.`,
      );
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
    setRequestError(null);
    setFieldError(null);
    const parsedKey = key.trim();
    if (!isCredential) {
      if (parsedKey.startsWith('{') || parsedKey.startsWith('[')) {
        setFieldError('Use a Vertex API key, not credential JSON.');
        return;
      }
      if (!parsedKey) {
        setFieldError('Enter an API key.');
        return;
      }
    }
    if (isCredential && !credential) {
      setFieldError('Choose or paste the Google credential JSON.');
      return;
    }
    if (!isExpress && !project.trim()) {
      setRequestError('Enter a project ID.');
      return;
    }
    if (isCredential) {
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
    if (busy || (isCredential && !credential)) return;
    setRequestError(null);
    try {
      let upstream = opened ?? createdShell.current;
      if (!upstream) {
        upstream = await create.mutateAsync({
          name:
            name.trim() ||
            (isCredential ? 'Vertex credential' : 'Vertex API key'),
          kind: isCredential ? 'vertex_credential' : 'vertex_api_key',
          ...target,
          ...(isCredential ? { vertex_credential_type: credential?.type } : {}),
        });
        createdShell.current = upstream;
      }
      const result =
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
              body: { api_key_value: key.trim() },
            });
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
        <RadioGroup
          name="vertex-mode"
          value={mode}
          onValueChange={(value) => {
            setMode(value as VertexConnectMode);
            setFieldError(null);
          }}
          className="flex flex-col gap-2"
        >
          <KindOption
            value="express"
            selected={mode === 'express'}
            icon={<KeyRound className="w-4 h-4" />}
            title="Express key"
            description="Generate and count content only."
            onActivate={() => setStep('input')}
          />
          <KindOption
            value="cloud_api_key"
            selected={mode === 'cloud_api_key'}
            icon={<KeyRound className="w-4 h-4" />}
            title="Cloud API key"
            description="A project-bound key for generation, streaming, and token counting."
            onActivate={() => setStep('input')}
          />
          <KindOption
            value="credential"
            selected={isCredential}
            icon={<UserRound className="w-4 h-4" />}
            title="Credential file"
            description="A Google credential for Vertex generation, caching, model discovery, and Live."
            onActivate={() => setStep('input')}
          />
        </RadioGroup>
      </div>
    );
  } else if (step === 'finish') {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title={opened ? saveLabel : 'Name & save'}
          subtitle={
            isCredential
              ? 'cc-lb checks the credential before installing it.'
              : 'Vertex preflight passed.'
          }
        />
        {!opened ? (
          <Field label="Upstream name">
            <input
              className={INPUT_CLASS}
              value={name}
              readOnly={lockedSpec || busy}
              autoFocus
              onChange={(event) => setName(event.target.value)}
            />
          </Field>
        ) : null}
        {createdShell.current && requestError ? (
          <p className="text-body-sm text-text-muted">
            Upstream created. Retry installing its{' '}
            {isCredential ? 'credential' : 'key'} here or from the upstream
            page.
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
            isCredential
              ? 'Add a Google credential'
              : isExpress
                ? 'Add Express key'
                : 'Add Cloud API key'
          }
        />
        {isCredential ? (
          <Field
            label="Credential JSON"
            hint={
              installedType
                ? `Expected type: ${CREDENTIAL_LABEL[installedType]}.`
                : 'Stored encrypted. cc-lb never shows its contents.'
            }
            error={fieldError ?? undefined}
          >
            <input
              type="file"
              accept=".json,application/json"
              aria-label="Credential JSON file"
              disabled={busy}
              onChange={(event) => {
                const file = event.target.files?.[0];
                if (!file) return;
                setCredential(null);
                const version = ++credentialRead.current;
                const reader = new FileReader();
                reader.onload = () => {
                  if (credentialRead.current === version)
                    loadCredential(String(reader.result ?? ''));
                };
                reader.onerror = () => {
                  if (credentialRead.current === version)
                    setFieldError('Could not read the credential file.');
                };
                reader.readAsText(file);
              }}
            />
            <textarea
              className={cx(INPUT_CLASS, 'mt-2 min-h-24 font-mono text-data')}
              aria-label="Paste credential JSON"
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
            {credential ? (
              <p className="mt-1 text-caption text-text-muted">
                Credential loaded: {CREDENTIAL_LABEL[credential.type]}
              </p>
            ) : null}
          </Field>
        ) : (
          <Field label="API key" error={fieldError ?? undefined}>
            <input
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
        {!isExpress ? (
          <>
            <Field label="Project ID">
              <input
                className={INPUT_CLASS}
                value={project}
                readOnly={lockedSpec || busy}
                onChange={(event) => setProject(event.target.value)}
              />
            </Field>
            <Field label="Location" hint="Defaults to global.">
              <input
                className={INPUT_CLASS}
                value={location}
                readOnly={lockedSpec || busy}
                onChange={(event) => setLocation(event.target.value)}
              />
            </Field>
          </>
        ) : null}
        {requestNotice}
      </div>
    );
  }

  return {
    rail,
    activeIndex: step === 'mode' ? 0 : step === 'input' ? 1 : 2,
    body,
    footer: (
      <>
        {step === 'finish' || (step === 'input' && !lockedSpec) ? (
          <Button
            disabled={busy}
            onClick={() => {
              setRequestError(null);
              setStep(step === 'finish' ? 'input' : 'mode');
            }}
          >
            Back
          </Button>
        ) : null}
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={busy}
          onClick={() => {
            if (step === 'mode') setStep('input');
            else if (step === 'input') void check();
            else void save();
          }}
        >
          {step === 'finish'
            ? opened
              ? saveLabel
              : 'Add upstream'
            : 'Continue'}
        </Button>
      </>
    ),
    busy,
  };
}
