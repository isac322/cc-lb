import { RadioGroup } from '@base-ui/react/radio-group';
import { KeyRound } from 'lucide-react';
import { type ReactNode, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { Upstream } from '../../../lib/api';
import {
  useCreateUpstream,
  useInstallUpstreamApiKey,
  usePreflightApiKey,
} from '../../../lib/queries';
import { Button, Field, INPUT_CLASS } from '../../ui/primitives';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import { KindOption, StepHeading } from './parts';

type VertexConnectMode = 'express' | 'cloud_api_key';
type VertexStep = 'mode' | 'input' | 'finish';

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
  const createdShell = useRef<Upstream | null>(null);
  const [opened] = useState(replace);
  const [mode, setMode] = useState<VertexConnectMode>(
    opened?.vertex?.express ? 'express' : 'cloud_api_key',
  );
  const [step, setStep] = useState<VertexStep>(opened ? 'input' : 'mode');
  const [key, setKey] = useState('');
  const [project, setProject] = useState(opened?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    opened?.vertex?.location ?? 'global',
  );
  const [name, setName] = useState('');
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [requestError, setRequestError] = useState<string | null>(null);

  const busy = preflight.isPending || create.isPending || installKey.isPending;
  const isExpress = mode === 'express';
  const lockedSpec = opened !== null || createdShell.current !== null;
  const rail = [
    { title: 'Google Cloud', hint: 'Choose a connection' },
    { title: 'API key', hint: 'Add access' },
    {
      title: opened ? 'Save key' : 'Name & save',
      hint: 'Confirm the upstream',
    },
  ];
  const target = isExpress
    ? { express: true }
    : {
        project_id: project.trim(),
        location: location.trim() || 'global',
      };

  const check = async () => {
    setRequestError(null);
    setFieldError(null);
    const parsedKey = key.trim();
    if (parsedKey.startsWith('{') || parsedKey.startsWith('[')) {
      setFieldError('Use a Vertex API key, not credential JSON.');
      return;
    }
    if (!parsedKey) {
      setFieldError('Enter an API key.');
      return;
    }
    if (!isExpress && !project.trim()) {
      setFieldError('Enter a project ID.');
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
    if (busy) return;
    setRequestError(null);
    try {
      let upstream = opened ?? createdShell.current;
      if (!upstream) {
        upstream = await create.mutateAsync({
          name: name.trim() || 'Vertex API key',
          kind: 'vertex_api_key',
          ...target,
        });
        createdShell.current = upstream;
      }
      const result = await installKey.mutateAsync({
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
        </RadioGroup>
      </div>
    );
  } else if (step === 'finish') {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title={opened ? 'Save key' : 'Name & save'}
          subtitle="Vertex preflight passed."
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
            Upstream created. Retry installing its key here or from the upstream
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
          title={isExpress ? 'Add Express key' : 'Add Cloud API key'}
        />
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
              ? 'Save key'
              : 'Add upstream'
            : 'Continue'}
        </Button>
      </>
    ),
    busy,
  };
}
