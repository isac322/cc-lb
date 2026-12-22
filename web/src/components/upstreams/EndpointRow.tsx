// Where an upstream sends requests, as one row of its Connection section. The
// effective endpoint always shows: the provider's own, or the custom URL. The
// provider's official base URL is the default and is never stored as custom.
import { Input } from '@ui-sdk/react/input';
import { useEffect, useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../lib/authSession';
import { defaultEndpointFor } from '../../lib/providers';
import { type Upstream, useUpdateUpstreamDestination } from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { ValueRow } from '../kit/ValueRow';
import { Button, cx, INPUT_SM_CLASS } from '../ui/primitives';
import { isAnthropicBaseUrl } from './connect/apiKeyCopy';
import { errorMessage } from './connect/useOAuthConnectSession';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from './staleRevision';

const DEFAULT_LABELS = {
  anthropic_api_key: 'Anthropic',
  anthropic_oauth: 'Anthropic',
  openai_api_key: 'OpenAI',
  openai_oauth: 'OpenAI',
  gemini_api_key: 'Gemini',
  gemini_oauth: 'Gemini',
  xai_api_key: 'xAI (Grok)',
  xai_oauth: 'xAI (Grok)',
} satisfies Record<
  Exclude<Upstream['kind'], 'vertex_api_key' | 'vertex_credential'>,
  string
>;

function endpointFor(upstream: Upstream) {
  if (
    upstream.kind === 'vertex_api_key' ||
    upstream.kind === 'vertex_credential'
  ) {
    const location = upstream.vertex?.location ?? 'global';
    return {
      label: `Vertex · ${upstream.vertex?.express ? 'Express' : location}`,
      baseUrl: defaultEndpointFor(upstream.kind, location),
    };
  }
  return {
    label: DEFAULT_LABELS[upstream.kind],
    baseUrl: defaultEndpointFor(upstream.kind),
  };
}

function isDefaultBaseUrl(baseUrl: string, defaultBaseUrl: string) {
  if (defaultBaseUrl === defaultEndpointFor('anthropic_api_key')) {
    return isAnthropicBaseUrl(baseUrl);
  }

  const trimmed = baseUrl.trim();
  if (trimmed === '') return true;
  // URL drops empty query/hash markers, but those are not the bare provider
  // root and must remain editable custom URLs.
  if (trimmed.includes('?') || trimmed.includes('#')) return false;

  try {
    const actual = new URL(trimmed);
    const expected = new URL(defaultBaseUrl);
    return (
      actual.protocol === expected.protocol &&
      actual.hostname === expected.hostname &&
      actual.port === expected.port &&
      actual.pathname === expected.pathname &&
      actual.username === '' &&
      actual.password === ''
    );
  } catch {
    return false;
  }
}

export function EndpointRow({
  upstream,
  kind,
  editing: editingProp,
  onEditingChange,
}: {
  upstream: Upstream;
  kind: 'api_key' | 'oauth' | 'credential';
  /** Controlled, so another part of the page can open it; else on its own. */
  editing?: boolean;
  onEditingChange?: (editing: boolean) => void;
}) {
  const canEdit = useOrdinaryPermission()('upstream_credentials:update');
  const [ownEditing, setOwnEditing] = useState(false);
  const editing = canEdit && (editingProp ?? ownEditing);
  const setEditing = (next: boolean) => {
    setOwnEditing(next);
    onEditingChange?.(next);
  };
  const endpoint = endpointFor(upstream);
  const hint =
    kind === 'api_key'
      ? `Requests and key checks go here instead of ${endpoint.label}.`
      : `Requests go here instead of ${endpoint.label}.`;
  const custom =
    upstream.base_url != null &&
    !isDefaultBaseUrl(upstream.base_url, endpoint.baseUrl);
  const customUrl = custom ? (upstream.base_url ?? '') : '';
  const [baseUrl, setBaseUrl] = useState(customUrl);
  // Value and revision captured when editing began. Save intent is judged
  // against this baseline, not live props, so a background refetch can
  // never turn an untouched field into a change; saving against the opening
  // revision makes another admin's newer save a stale_revision refusal
  // instead of a silent overwrite.
  const baseUrlBaseline = useRef(customUrl);
  const revisionBaseline = useRef(upstream.spec_revision);
  const hintId = useId();
  // Failures render next to the input; Undo reports its own.
  const update = useUpdateUpstreamDestination();

  // Opening (from Edit or from the usage section) starts from the stored URL.
  const wasEditing = useRef(editing);
  const specRevision = upstream.spec_revision;
  useEffect(() => {
    if (editing && !wasEditing.current) {
      setBaseUrl(customUrl);
      baseUrlBaseline.current = customUrl;
      revisionBaseline.current = specRevision;
      update.reset();
    }
    wasEditing.current = editing;
  }, [editing, customUrl, specRevision, update]);

  const trimmed = baseUrl.trim();
  const unchanged = trimmed === baseUrlBaseline.current;
  const guard = useDirtyGuard({
    dirty: editing && !unchanged,
    onDiscard: () => setEditing(false),
    searchKeys: ['selectedId', 'view'],
  });

  const restore = (previous: string, specRevision: number) =>
    update
      .mutateAsync({
        id: upstream.id,
        body: { base_url: previous },
        spec_revision: specRevision,
      })
      .catch((e: unknown) => {
        toast.error(`Undo failed: ${errorMessage(e)}`);
      });

  /** Switch back to the provider default; undo restores the custom URL. */
  const switchToDefault = () => {
    const previous = custom ? upstream.base_url : null;
    update.mutate(
      {
        id: upstream.id,
        body: { clear_base_url: true },
        spec_revision: revisionBaseline.current,
      },
      {
        onSuccess: (updated) => {
          setEditing(false);
          if (!previous) return;
          undoToast({
            message: 'Using the default endpoint',
            onUndo: () => void restore(previous, updated.spec_revision),
          });
        },
      },
    );
  };

  const save = () => {
    if (trimmed === '' || unchanged || update.isPending) return;
    // A provider's own URL is the default, never stored as a custom value.
    if (isDefaultBaseUrl(trimmed, endpoint.baseUrl)) {
      switchToDefault();
      return;
    }
    update.mutate(
      {
        id: upstream.id,
        body: { base_url: trimmed },
        spec_revision: revisionBaseline.current,
      },
      {
        onSuccess: () => {
          toast.success('Custom endpoint saved');
          setEditing(false);
        },
      },
    );
  };

  const cancel = () => setEditing(false);

  return (
    <>
      <ValueRow
        label="Endpoint"
        data-testid="upstream-endpoint-row"
        value={
          custom ? (
            <span className="font-mono text-data font-normal break-all">
              {upstream.base_url}
            </span>
          ) : (
            endpoint.label
          )
        }
        note={custom || editing ? undefined : 'default'}
        editLabel="Change endpoint"
        onEdit={canEdit ? () => setEditing(true) : undefined}
        editor={
          editing ? (
            <div
              className="flex max-w-lg flex-col gap-2"
              aria-busy={update.isPending}
            >
              <Input
                type="text"
                aria-label="Base URL"
                aria-describedby={hintId}
                aria-invalid={update.error ? true : undefined}
                className={cx(INPUT_SM_CLASS, 'font-mono')}
                value={baseUrl}
                autoFocus
                spellCheck={false}
                placeholder="https://proxy.example.com"
                disabled={update.isPending}
                onChange={(event) => setBaseUrl(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') save();
                  if (event.key === 'Escape') {
                    event.stopPropagation();
                    guard.guardClose(cancel);
                  }
                }}
              />
              <p id={hintId} className="text-body-sm text-text-faint">
                {hint}
              </p>
              {update.error ? (
                <p role="alert" className="text-body-sm text-danger-text">
                  {isStaleRevision(update.error)
                    ? STALE_EDITOR_MESSAGE
                    : errorMessage(update.error)}
                </p>
              ) : null}
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  variant="primary"
                  loading={update.isPending}
                  disabled={update.isPending || trimmed === '' || unchanged}
                  onClick={save}
                >
                  Save endpoint
                </Button>
                <Button disabled={update.isPending} onClick={cancel}>
                  Cancel
                </Button>
                {custom ? (
                  <Button
                    variant="ghost"
                    disabled={update.isPending}
                    onClick={switchToDefault}
                  >
                    Use default
                  </Button>
                ) : null}
              </div>
            </div>
          ) : undefined
        }
      />
      <DirtyGuardDialog
        guard={guard}
        subject={`the ${upstream.name} endpoint`}
      />
    </>
  );
}
