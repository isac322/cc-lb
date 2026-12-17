import { type ReactNode, useEffect, useState } from 'react';
import { toast } from 'sonner';
import type { Upstream, UpstreamKind } from '../../../lib/api';
import {
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import {
  useCreateUpstream,
  useInstallUpstreamWifCredential,
  useUpdateUpstream,
  useUpstreamCatalog,
} from '../../../lib/queries';
import { Button, Field, INPUT_CLASS, Notice } from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import {
  buildWifConfig,
  initialWifDraft,
  WifConfigForm,
  type WifFormDraft,
} from '../WifConfigForm';
import { StepHeading } from './parts';

export interface WifConnectFlow {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
}

export function wifUpstreamKindForProvider(
  provider: ProviderFamily,
): UpstreamKind | null {
  switch (provider) {
    case 'anthropic':
      return 'anthropic_api_key';
    case 'openai':
      return 'openai_api_key';
    case 'gemini':
      return 'vertex_credential';
    case 'xai':
      return null;
  }
}

function defaultWifName(provider: ProviderFamily): string {
  return `${PROVIDER_LABELS[provider]} WIF`;
}

export function useWifConnect({
  replace,
  provider,
  enabled = true,
  onCancel,
  onBackToKind,
  onDone,
}: {
  replace: Upstream | null;
  provider: ProviderFamily;
  enabled?: boolean;
  onCancel: () => void;
  onBackToKind?: () => void;
  onDone: (upstream: Upstream) => void;
}): WifConnectFlow {
  const catalogQ = useUpstreamCatalog(enabled);
  const createUpstream = useCreateUpstream();
  const installWif = useInstallUpstreamWifCredential();
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const isReplace = replace !== null;
  const [geminiTargetKind, setGeminiTargetKind] = useState<
    'vertex_credential' | 'gemini_api_key'
  >('vertex_credential');
  const effectiveKind: UpstreamKind =
    replace?.kind ??
    (provider === 'gemini'
      ? geminiTargetKind
      : wifUpstreamKindForProvider(provider)) ??
    'anthropic_api_key';
  const effectiveProvider = providerOf(effectiveKind);

  const [name, setName] = useState(() =>
    replace ? replace.name : defaultWifName(effectiveProvider),
  );
  const [projectId, setProjectId] = useState(replace?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    replace?.vertex?.location ?? 'global',
  );
  const [draft, setDraft] = useState<WifFormDraft>(() =>
    initialWifDraft(effectiveKind, replace?.wif_config, replace?.base_url),
  );
  const [error, setError] = useState<string | null>(null);

  // Sync defaults when the user changes provider in the create wizard before entering this step.
  useEffect(() => {
    if (isReplace) return;
    setDraft(initialWifDraft(effectiveKind, null, null));
    setName(defaultWifName(effectiveProvider));
    setError(null);
  }, [isReplace, effectiveKind, effectiveProvider]);

  const busy =
    createUpstream.isPending ||
    installWif.isPending ||
    updateUpstream.isPending;

  const submit = async () => {
    if (busy) return;
    setError(null);

    if (!isReplace && !name.trim()) {
      setError('Enter an upstream name.');
      return;
    }
    if (effectiveKind === 'vertex_credential') {
      if (!projectId.trim()) {
        setError('Enter a Google Cloud project ID for Vertex WIF.');
        return;
      }
      if (!location.trim()) {
        setError('Enter a Vertex AI location.');
        return;
      }
    }

    const built = buildWifConfig(draft);
    if (!built.ok) {
      setError(built.error);
      return;
    }

    const trimmedBaseUrl = draft.baseUrl.trim();
    try {
      if (isReplace && replace) {
        let updated = await installWif.mutateAsync({
          id: replace.id,
          spec_revision: replace.spec_revision,
          body: {
            wif_config: built.config,
            ...(draft.baseUrlOpen && trimmedBaseUrl
              ? { base_url: trimmedBaseUrl }
              : replace.base_url && (!draft.baseUrlOpen || !trimmedBaseUrl)
                ? { clear_base_url: true }
                : {}),
            skip_preflight: draft.skipPreflight,
          },
        });
        if (
          effectiveKind === 'vertex_credential' &&
          replace.vertex?.express === false &&
          (projectId.trim() !== (replace.vertex.project_id ?? '') ||
            (location.trim() || 'global') !==
              (replace.vertex.location ?? 'global'))
        ) {
          updated = await updateUpstream.mutateAsync({
            id: updated.id,
            spec_revision: updated.spec_revision,
            body: {
              project_id: projectId.trim(),
              location: location.trim() || 'global',
              skip_preflight: draft.skipPreflight,
            },
          });
        }
        toast.success(`${updated.name} WIF configuration saved`);
        onDone(updated);
        return;
      }

      const created = await createUpstream.mutateAsync({
        name: name.trim(),
        kind: effectiveKind,
        credential_mode: 'wif',
        wif_config: built.config,
        ...(draft.baseUrlOpen && trimmedBaseUrl
          ? { base_url: trimmedBaseUrl }
          : {}),
        ...(effectiveKind === 'vertex_credential'
          ? {
              project_id: projectId.trim(),
              location: location.trim() || 'global',
              express: false,
            }
          : {}),
        skip_preflight: draft.skipPreflight,
      });
      toast.success(`${created.name} added`);
      onDone(created);
    } catch (err) {
      setError(
        isStaleRevision(err)
          ? STALE_EDITOR_MESSAGE
          : err instanceof Error
            ? err.message
            : 'Could not save WIF configuration.',
      );
    }
  };

  const rail = isReplace
    ? [{ title: 'Workload identity', hint: 'Stage 1 & 2 federation' }]
    : [{ title: 'Workload identity', hint: 'Stage 1 & 2 federation' }];

  const body = (
    <div className="flex flex-col gap-4">
      <StepHeading
        title={
          isReplace
            ? replace?.credential_mode === 'wif'
              ? `Edit WIF for ${replace.name}`
              : `Switch ${replace?.name} to WIF`
            : `Connect ${PROVIDER_LABELS[effectiveProvider]} via WIF`
        }
        subtitle={
          isReplace && replace?.credential_mode !== 'wif'
            ? 'Switching removes the stored static secret atomically once saved.'
            : 'Exchange short-lived workload proofs without storing static API keys.'
        }
      />

      {error ? (
        <Notice tone="danger" role="alert">
          {error}
        </Notice>
      ) : null}

      {!isReplace ? (
        <Field label="Name">
          <input
            aria-label="Upstream name"
            className={INPUT_CLASS}
            value={name}
            disabled={busy}
            onChange={(e) => setName(e.target.value)}
          />
        </Field>
      ) : null}

      {!isReplace && provider === 'gemini' ? (
        <Field label="Google WIF API target">
          <Select
            aria-label="Google WIF API target"
            value={geminiTargetKind}
            options={[
              { value: 'vertex_credential', label: 'Vertex AI (Cloud)' },
              {
                value: 'gemini_api_key',
                label: 'Gemini Direct API (experimental)',
              },
            ]}
            disabled={busy}
            className="w-full"
            onChange={(next) =>
              setGeminiTargetKind(
                next as 'vertex_credential' | 'gemini_api_key',
              )
            }
          />
        </Field>
      ) : null}

      {effectiveKind === 'vertex_credential' &&
      (!isReplace || replace?.vertex?.express === false) ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Project ID">
            <input
              aria-label="Project ID"
              className={INPUT_CLASS}
              value={projectId}
              placeholder="my-gcp-project"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setProjectId(e.target.value)}
            />
          </Field>
          <Field label="Location">
            <input
              aria-label="Location"
              className={INPUT_CLASS}
              value={location}
              placeholder="global"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setLocation(e.target.value)}
            />
          </Field>
        </div>
      ) : null}

      <WifConfigForm
        kind={effectiveKind}
        draft={draft}
        onChange={setDraft}
        catalog={catalogQ?.data ?? null}
        busy={busy}
      />
    </div>
  );

  const footer = (
    <>
      {!isReplace && onBackToKind ? (
        <Button variant="ghost" disabled={busy} onClick={onBackToKind}>
          Back
        </Button>
      ) : null}
      <Button variant="ghost" disabled={busy} onClick={onCancel}>
        Cancel
      </Button>
      <Button
        variant="primary"
        loading={busy}
        data-testid="wif-connect-submit"
        onClick={() => void submit()}
      >
        {busy
          ? 'Saving…'
          : isReplace
            ? replace?.credential_mode === 'wif'
              ? 'Save changes'
              : 'Switch to WIF'
            : 'Add WIF upstream'}
      </Button>
    </>
  );

  return {
    rail,
    activeIndex: 0,
    body,
    footer,
    busy,
  };
}
