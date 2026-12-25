import { useQueryClient } from '@tanstack/react-query';
import { FieldError, Field as SdkField } from '@ui-sdk/react/field';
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
import { isMissingCredentialError } from '../../../lib/providers';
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
import { Button, cx, Field, INPUT_CLASS, Notice } from '../../ui/primitives';
import { FallbackLocationsField } from '../FallbackLocations';
import {
  AddedNote,
  ChoiceList,
  ChoiceRow,
  SavingNote,
  StepHeading,
  UnfinishedNote,
  WizardFacts,
  type WizardStep,
} from './parts';
import {
  freeName,
  nameConflict,
  saveErrorMessage,
  takenUpstreamNames,
  useSingleFlight,
} from './saving';

type VertexConnectMode = 'express' | 'cloud_api_key' | 'credential';
type VertexStep = 'mode' | 'input' | 'finish';

const CREDENTIAL_LABEL: Record<VertexCredentialType, string> = {
  service_account: 'Service account',
  authorized_user: 'Authorized user',
  impersonated_service_account: 'Impersonated service account',
};

/** Looks like a filled button, not like the browser's bare picker. */
const FILE_INPUT_CLASS =
  'w-full text-body-sm text-text-muted file:mr-3 file:min-h-8 file:cursor-pointer file:rounded-sm file:border file:border-subtle-strong file:bg-raise file:px-3 file:text-body-sm file:font-medium file:text-text hover:file:bg-hover-bg max-lg:file:min-h-11 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

interface Credential {
  raw: string;
  type: VertexCredentialType;
  projectId: string | null;
}

/** The credential in a pasted or chosen JSON text, or what is wrong with it. */
function readCredential(raw: string): Credential | string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return 'Choose or paste a valid Google credential JSON file.';
  }
  if (!parsed || typeof parsed !== 'object' || !('type' in parsed)) {
    return 'The Google credential JSON must include a credential type.';
  }
  const type = VertexCredentialTypeSchema.safeParse(parsed.type);
  if (!type.success) return 'Choose a supported Google credential type.';
  return {
    raw,
    type: type.data,
    projectId:
      'project_id' in parsed && typeof parsed.project_id === 'string'
        ? parsed.project_id.trim()
        : null,
  };
}

export interface VertexConnect {
  rail: readonly WizardStep[];
  activeIndex: number;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
  /** Something was entered that closing would lose. */
  dirty: boolean;
  attempt: number;
  /** The primary button's action, while it can be pressed. */
  submit: (() => void) | undefined;
  /** Created here, but still without its key or credential. */
  unfinished: Upstream | null;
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
  const queryClient = useQueryClient();
  const preflight = usePreflightApiKey();
  const create = useCreateUpstream();
  const updateSpec = useUpdateUpstream({ inlineError: true });
  const installKey = useInstallUpstreamApiKey();
  const installCredential = useInstallUpstreamGoogleCredential();
  const credentialRead = useRef(0);
  const [pickerRevision, setPickerRevision] = useState(0);
  const once = useSingleFlight();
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
  const [credential, setCredential] = useState<Credential | null>(null);
  /** What was typed, until it reads as a credential. */
  const [credentialText, setCredentialText] = useState('');
  const [project, setProject] = useState(opened?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    opened?.vertex?.location ?? 'global',
  );
  const [fallbacks, setFallbacks] = useState(() =>
    formatLocationList(opened?.vertex?.fallback_locations),
  );
  const [name, setName] = useState('');
  const nameTyped = useRef(false);
  const [nameError, setNameError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [projectError, setProjectError] = useState<string | null>(null);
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
  const secret = isCredential ? 'credential' : 'key';
  const secretStep = { title: isCredential ? 'Credential' : 'Key' };
  const rail: readonly WizardStep[] = revertingFromWif
    ? [{ title: 'Google credential' }]
    : opened
      ? [canInstall ? secretStep : { title: 'Location' }, { title: 'Save' }]
      : [{ title: 'Type' }, secretStep, { title: 'Name' }];
  const target = isExpress
    ? { express: true }
    : { project_id: projectId, location: region };

  const refuse = () => setAttempt((count) => count + 1);
  const acceptCredential = (next: Credential) => {
    if (!lockedSpec && !project.trim() && next.projectId) {
      setProject(next.projectId);
      setProjectError(null);
    }
    setCredentialText('');
    setCredential(next);
  };
  const loadCredential = (raw: string) => {
    setReading(false);
    setCredential(null);
    setFieldError(null);
    setRequestError(null);
    const read = readCredential(raw);
    if (typeof read === 'string') setFieldError(read);
    else acceptCredential(read);
  };
  // Half a JSON is no mistake yet, so typing only ever clears an error.
  const typeCredential = (text: string) => {
    credentialRead.current += 1;
    setCredential(null);
    setFieldError(null);
    setRequestError(null);
    const read = readCredential(text);
    if (typeof read === 'string') setCredentialText(text);
    else acceptCredential(read);
  };
  const finish = () => {
    if (!opened && !lockedSpec && !nameTyped.current) {
      setName(
        freeName(
          isCredential ? 'Vertex credential' : 'Vertex API key',
          takenUpstreamNames(queryClient),
        ),
      );
    }
    setStep('finish');
  };

  const check = async () => {
    if (busy) return;
    if (canInstall && isCredential && !credential) {
      const problem =
        fieldError ??
        (credentialText.trim() ? readCredential(credentialText) : null);
      if (typeof problem === 'string') {
        setFieldError(problem);
        refuse();
        return;
      }
    }
    setRequestError(null);
    setFieldError(null);
    if (
      hasSecret &&
      !isCredential &&
      (parsedKey.startsWith('{') || parsedKey.startsWith('['))
    ) {
      setFieldError('Use a Vertex API key, not credential JSON.');
      refuse();
      return;
    }
    if (!isExpress && !projectId) {
      setProjectError('Enter a project ID.');
      refuse();
      return;
    }
    if (isCredential || !hasSecret) {
      finish();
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
      const code = result.remediation[0]?.code;
      if (result.verdict === 'ok') finish();
      else if (
        isExpress &&
        code !== 'key_forbidden' &&
        code !== 'probe_unreachable'
      ) {
        setFieldError('Vertex rejected this key.');
      } else {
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
    if (busy || (!targetChanged && !hasSecret)) return;
    setSaving(true);
    setRequestError(null);
    setNameError(null);
    let upstream = savedUpstream;
    try {
      if (!upstream) {
        upstream = await create.mutateAsync({
          name: name.trim(),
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
      const conflict = upstream ? null : nameConflict(error);
      if (conflict !== null) setNameError(conflict);
      else setRequestError(saveErrorMessage(error));
    } finally {
      setSaving(false);
    }
  };

  const requestNotice = requestError ? (
    <Notice tone="danger" role="alert">
      {requestError}
    </Notice>
  ) : null;

  let body: ReactNode;
  if (step === 'mode') {
    body = (
      <div className="flex flex-col gap-4">
        <StepHeading title="Sign in to Vertex AI" />
        <ChoiceList legend="Google Cloud connection">
          <ChoiceRow
            icon={<KeyRound className="size-4" strokeWidth={1.75} />}
            title="Express key"
            description="Generates and counts tokens only"
            onClick={() => {
              setMode('express');
              setFieldError(null);
              setStep('input');
            }}
          />
          <ChoiceRow
            icon={<KeyRound className="size-4" strokeWidth={1.75} />}
            title="Cloud API key"
            description="Generates, streams and counts tokens"
            onClick={() => {
              setMode('cloud_api_key');
              setFieldError(null);
              setStep('input');
            }}
          />
          <ChoiceRow
            icon={<UserRound className="size-4" strokeWidth={1.75} />}
            title="Credential file"
            description="Adds caching, the model list and Live"
            onClick={() => {
              setMode('credential');
              setFieldError(null);
              setStep('input');
            }}
          />
        </ChoiceList>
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
                : 'Name the upstream'
          }
          subtitle={
            targetChanged || isCredential
              ? undefined
              : 'Vertex AI accepted the key.'
          }
        />
        {targetChanged ? (
          <WizardFacts
            items={[
              {
                label: 'Project ID',
                value: projectId,
                note: projectChanged ? 'changed' : undefined,
              },
              {
                label: 'Location',
                value: region,
                note: locationChanged ? 'changed' : undefined,
              },
              ...(fallbacksChanged || fallbackText
                ? [
                    {
                      label: 'Fallback locations',
                      value: fallbackText || 'None',
                      note: fallbacksChanged ? 'changed' : undefined,
                    },
                  ]
                : []),
            ]}
          />
        ) : null}
        {!opened ? (
          <Field label="Upstream name" error={nameError ?? undefined}>
            <Input
              className={INPUT_CLASS}
              value={name}
              readOnly={lockedSpec || busy}
              autoFocus
              onChange={(event) => {
                nameTyped.current = true;
                setName(event.target.value);
                setNameError(null);
              }}
            />
          </Field>
        ) : null}
        {opened && savedUpstream !== opened && requestError ? (
          <p className="text-body-sm text-text-muted">
            Settings saved. The {secret} replacement could not be confirmed.
          </p>
        ) : null}
        {opened ? (
          hasSecret &&
          !isMissingCredentialError(opened.status.last_apply_error) ? (
            <SavingNote>Saving deletes the old {secret}.</SavingNote>
          ) : null
        ) : (
          <AddedNote />
        )}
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
                ? `${secretStep.title}, project and location`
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
                ? 'Leave blank to keep the current credential.'
                : undefined
            }
            // An error about typed text stands at the text box below.
            error={(credentialText ? null : fieldError) ?? undefined}
            required={!(opened && canEditTarget)}
          >
            <FileInput
              accept=".json,application/json"
              className={FILE_INPUT_CLASS}
              aria-label="Credential JSON file"
              data-agent-secret
              key={pickerRevision}
              disabled={busy}
              name="vertex-credential"
              onFile={(file) => {
                setCredential(null);
                setCredentialText('');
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
            <SdkField
              className="contents"
              invalid={fieldError !== null && credentialText !== ''}
            >
              <Textarea
                className={cx(INPUT_CLASS, 'mt-2 min-h-24 font-mono text-data')}
                aria-label="Paste credential JSON"
                data-agent-secret
                placeholder={
                  credential ? 'Paste another to replace it' : 'Paste the JSON'
                }
                spellCheck={false}
                autoComplete="off"
                readOnly={busy}
                value={credentialText}
                onChange={(event) => typeCredential(event.target.value)}
                onPaste={(event) => {
                  // A whole credential pasted at once is judged at once.
                  if (busy || credentialText !== '') return;
                  event.preventDefault();
                  const text = event.clipboardData.getData('text');
                  credentialRead.current += 1;
                  setCredentialText(text);
                  loadCredential(text);
                }}
              />
              {fieldError && credentialText ? (
                <FieldError
                  match
                  render={<span />}
                  className="text-caption text-danger-text"
                >
                  {fieldError}
                </FieldError>
              ) : null}
            </SdkField>
            {credential ? (
              <p className="mt-1 text-body-sm text-text">
                Credential loaded: {CREDENTIAL_LABEL[credential.type]}
              </p>
            ) : null}
            {opened &&
            canEditTarget &&
            (credential || credentialText || fieldError) ? (
              <Button
                size="sm"
                variant="ghost"
                disabled={busy}
                onClick={() => {
                  // Reset the SDK selection and the native FileList together.
                  setPickerRevision((previous) => previous + 1);
                  setCredential(null);
                  setCredentialText('');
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
            required={!(opened && canEditTarget)}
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
          <WizardFacts
            items={[
              ...(opened?.wif_config?.identity_id
                ? [
                    {
                      label: 'Current identity',
                      value: opened.wif_config.identity_id,
                    },
                  ]
                : []),
              { label: 'Project ID', value: projectId || 'Not set' },
              { label: 'Location', value: region },
              ...(fallbackText
                ? [{ label: 'Fallback locations', value: fallbackText }]
                : []),
            ]}
          />
        ) : !isExpress ? (
          <>
            <Field
              label="Project ID"
              error={projectError ?? undefined}
              required={canEditTarget}
            >
              <Input
                className={INPUT_CLASS}
                value={canEditTarget ? project : projectId}
                readOnly={!canEditTarget || busy}
                onChange={(event) => {
                  setProject(event.target.value);
                  setProjectError(null);
                }}
              />
            </Field>
            <Field
              label="Location"
              hint="Leave as global unless your project needs a region."
            >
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

  const unfinished = opened ? null : savedUpstream;
  let submit: (() => void) | undefined;
  if (revertingFromWif) {
    if (credential) submit = () => void once(save);
  } else if (step === 'input') {
    if (hasSecret || credentialText.trim() || targetChanged) {
      submit = () => void check();
    }
  } else if (step === 'finish' && (opened || name.trim())) {
    submit = () => void once(save);
  }

  return {
    rail,
    activeIndex: revertingFromWif
      ? 0
      : ['mode', 'input', 'finish'].indexOf(step) - (opened ? 1 : 0),
    body: (
      <>
        {body}
        {unfinished && !saving ? <UnfinishedNote secret={secret} /> : null}
      </>
    ),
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
            disabled={!submit}
            onClick={submit}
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
    dirty:
      parsedKey !== '' ||
      credential !== null ||
      credentialText.trim() !== '' ||
      (opened
        ? targetChanged
        : project.trim() !== '' ||
          region !== 'global' ||
          fallbackText !== '' ||
          name.trim() !== ''),
    attempt,
    submit,
    unfinished,
  };
}
