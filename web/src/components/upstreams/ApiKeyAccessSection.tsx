// Provider-native key verification, project provenance and reporting access.
// Anthropic keeps its workspace controls; other providers show serving-key
// access separately from administrator reporting capability.

import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { KeyRound } from 'lucide-react';
import { type ReactNode, useId, useState } from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  type ApiKeyAccess,
  apiKeyAccessOf,
  type Upstream,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { isMissingCredentialError } from '../../lib/providers';
import {
  useRecheckApiKey,
  useUpdateUpstream,
  useUpstreamWorkspaces,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { ValueRow } from '../kit/ValueRow';
import { DetailSection } from '../ui/DetailPane';
import { Button, cx, INPUT_SM_CLASS, Notice } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { Select } from '../ui/Select';
import { apiKeyNoticeOf, apiKeyUsable } from './ApiKeyNotice';
import {
  isAnthropicBaseUrl,
  KEY_TYPE_LABEL,
  shortWorkspaceId,
  usageFix,
} from './connect/apiKeyCopy';
import { ANCHOR_CLASS, ConsoleLink, WorkspaceIdHelp } from './connect/parts';
import { errorMessage } from './connect/useOAuthConnectSession';
import { EndpointRow } from './EndpointRow';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from './staleRevision';

/** `Service account key`, `All workspaces key`, … or null when unknown. */
function keyKindLabel(access: ApiKeyAccess): string | null {
  if (access.key_type) return `${KEY_TYPE_LABEL[access.key_type]} key`;
  if (access.key_class === 'org_scoped') return 'All workspaces key';
  if (access.key_class === 'workspace_bound') return 'Workspace key';
  return null;
}

export function ApiKeyAccessSection({
  upstream,
  workspaceEditing,
  onWorkspaceEditingChange,
  endpointEditing,
  onEndpointEditingChange,
  onReplace,
  onSwitchToWif,
  wifSwitchDisabledHint,
  onOpenOpenaiReporting,
  usageReportsStopped = false,
  usageAttribution = 'api_key',
}: {
  upstream: Upstream;
  /**
   * Controlled Workspace and Endpoint editors, so the pane's parent can keep
   * one inline editor (and one primary Save) open at a time. Uncontrolled if
   * omitted.
   */
  workspaceEditing?: boolean;
  onWorkspaceEditingChange?: (editing: boolean) => void;
  endpointEditing?: boolean;
  onEndpointEditingChange?: (editing: boolean) => void;
  /** Opens the pane's Replace key dialog (one dialog for the whole pane). */
  onReplace: () => void;
  /** Switches a stored-secret upstream to two-stage WIF in place. */
  onSwitchToWif?: () => void;
  /** When set, `Switch to WIF` renders disabled with this prerequisite hint. */
  wifSwitchDisabledHint?: string;
  /** Opens the unified OpenAI reporting drawer from Access rows (RPT-3 A). */
  onOpenOpenaiReporting?: () => void;
  /** Anthropic usage reports worked before and now fail. */
  usageReportsStopped?: boolean;
  /** Whose figures Anthropic reports: this key's, or the whole workspace's. */
  usageAttribution?: 'api_key' | 'workspace' | 'service_account';
}) {
  const can = useOrdinaryPermission();
  const canReplace = can('upstream_credentials:update');
  const canRecheck = can('upstreams:probe_stored');
  const canEdit = can('upstreams:update');
  const canChangeWorkspace = canEdit && canRecheck;
  const access = apiKeyAccessOf(upstream);
  const anthropic = upstream.kind === 'anthropic_api_key';
  const vertex = upstream.kind === 'vertex_api_key';
  const canEditVertexTarget =
    vertex && upstream.vertex?.express === false && canEdit;
  const vendor =
    !isAnthropicBaseUrl(upstream.base_url ?? '') && anthropic
      ? 'your endpoint'
      : anthropic
        ? 'Anthropic'
        : upstream.kind === 'openai_api_key'
          ? 'OpenAI'
          : vertex
            ? 'Vertex AI'
            : upstream.kind === 'xai_api_key'
              ? 'xAI'
              : 'Google';
  const recheck = useRecheckApiKey();
  const switchReasonId = useId();
  const [ownEditing, setOwnEditing] = useState(false);
  const editing = canChangeWorkspace && (workspaceEditing ?? ownEditing);
  const setEditing = (next: boolean) => {
    setOwnEditing(next);
    onWorkspaceEditingChange?.(next);
  };
  const [ownEndpointEditing, setOwnEndpointEditing] = useState(false);
  const editingEndpoint = endpointEditing ?? ownEndpointEditing;
  const setEndpointEditing = (next: boolean) => {
    setOwnEndpointEditing(next);
    onEndpointEditingChange?.(next);
  };
  if (access === null) return null;
  const ws = access.workspace;
  const orgScoped = access.key_class === 'org_scoped';
  const foreignBase = !isAnthropicBaseUrl(upstream.base_url ?? '');
  /** A rejected or unchecked key has no capabilities worth listing. */
  const keyUsable = apiKeyUsable(access);
  // The pane key notice owns the action that fixes its state.
  const notice = apiKeyNoticeOf(access);
  const noticeOwnsRecheck =
    anthropic && (notice === 'never_checked' || notice === 'check_failed');
  const recheckNow = () => recheck.mutate(upstream.id);

  // No key is saved at all: there is nothing to replace or check.
  const missing = isMissingCredentialError(upstream.status.last_apply_error);
  const status = missing
    ? { className: 'text-danger-text', label: 'None saved' }
    : access.inference === 'denied'
      ? { className: 'text-danger-text', label: `Rejected by ${vendor}` }
      : access.verified && access.inference === 'ok'
        ? { className: undefined, label: `Accepted by ${vendor}` }
        : { className: 'text-warn-text', label: 'Not verified' };
  const checkedAt = access.checked_at_unix_secs;
  const kindLabel = anthropic ? keyKindLabel(access) : null;

  const textAction = (label: string, onClick: () => void) => (
    <SdkButton
      type="button"
      className={cx(ANCHOR_CLASS, 'rounded-xs')}
      onClick={onClick}
    >
      {label}
    </SdkButton>
  );
  const fix = usageFix(access.key_class);
  const [usageValue, usageNote]: [ReactNode, ReactNode] = usageReportsStopped
    ? [
        <span key="v" className="text-warn-text">
          Reports stopped
        </span>,
        'showing the last report',
      ]
    : access.usage_report === 'ok'
      ? [
          'Reported by Anthropic',
          usageAttribution === 'workspace'
            ? 'for the whole workspace'
            : 'updated every 5 minutes',
        ]
      : [
          'Estimated by cc-lb',
          foreignBase ? (
            canReplace ? (
              <span key="n" className="inline-flex flex-wrap gap-x-1">
                {textAction("Use Anthropic's endpoint", () =>
                  setEndpointEditing(true),
                )}
                to get reported usage.
              </span>
            ) : (
              'Reported usage needs the Anthropic endpoint.'
            )
          ) : access.usage_report === 'error' ? (
            <span key="n" className="inline-flex flex-wrap gap-x-1">
              Anthropic didn't answer.
              {recheck.isPending || !canRecheck
                ? null
                : textAction('Re-check', recheckNow)}
            </span>
          ) : (
            <span key="n" className="inline-flex flex-wrap gap-x-1">
              {fix.inApp && canReplace ? (
                textAction(fix.action, onReplace)
              ) : fix.href ? (
                <ConsoleLink href={fix.href}>{fix.action}</ConsoleLink>
              ) : (
                fix.action
              )}
              to {fix.result}
              {!fix.inApp && canRecheck && !recheck.isPending
                ? textAction('Re-check', recheckNow)
                : null}
            </span>
          ),
        ];

  const workspaceNotice =
    anthropic && keyUsable && orgScoped && ws.mode === 'required' && !editing;
  const shortId = ws.id ? shortWorkspaceId(ws.id) : null;
  const showRecheck = !missing && !noticeOwnsRecheck && canRecheck;
  const showReplace =
    (canReplace || canEditVertexTarget) &&
    !(anthropic && notice === 'rejected');
  const showSwitch = onSwitchToWif !== undefined && canReplace;

  return (
    <DetailSection
      title="Connection"
      data-testid="api-key-access"
      action={
        <>
          {showSwitch ? (
            <Button
              variant="ghost"
              disabled={wifSwitchDisabledHint !== undefined}
              aria-describedby={
                wifSwitchDisabledHint ? switchReasonId : undefined
              }
              onClick={onSwitchToWif}
            >
              Switch to workload identity
            </Button>
          ) : null}
          {showRecheck ? (
            <Button loading={recheck.isPending} onClick={recheckNow}>
              {recheck.isPending ? 'Checking…' : 'Re-check'}
            </Button>
          ) : null}
          {showReplace ? (
            <Button
              iconLeft={canReplace ? <KeyRound /> : undefined}
              onClick={onReplace}
            >
              {!canReplace
                ? 'Edit project and location'
                : missing
                  ? 'Add key'
                  : 'Replace key'}
            </Button>
          ) : null}
        </>
      }
    >
      {showSwitch && wifSwitchDisabledHint ? (
        <p id={switchReasonId} className="text-body-sm text-text-faint">
          Workload identity is not available: {wifSwitchDisabledHint}
        </p>
      ) : null}
      {recheck.error ? (
        <Notice tone="danger" role="alert" title="The check did not run">
          {errorMessage(recheck.error)}
        </Notice>
      ) : null}
      {workspaceNotice ? (
        <Notice
          tone="warning"
          title="No workspace chosen"
          action={
            canChangeWorkspace ? (
              <Button onClick={() => setEditing(true)}>Choose workspace</Button>
            ) : undefined
          }
        >
          This key works in several workspaces. Choose the one requests are
          billed to.
        </Notice>
      ) : null}
      <div>
        <ValueRow
          label="API key"
          editLabel="API key"
          value={
            <span role="status" className={status.className}>
              {status.label}
            </span>
          }
          note={
            missing ? undefined : (
              <>
                {kindLabel ? `${kindLabel}, ` : null}
                {checkedAt === null ? (
                  'never checked'
                ) : (
                  <>
                    {access.verified ? 'checked ' : 'last tried '}
                    <RelativeTime ts={checkedAt * 1000} />
                  </>
                )}
              </>
            )
          }
        />
        <EndpointRow
          upstream={upstream}
          kind="api_key"
          editing={editingEndpoint}
          onEditingChange={setEndpointEditing}
        />
        {/* Without a key only a Vertex target has anything to say. */}
        {upstream.kind === 'xai_api_key' ||
        (missing && !vertex) ? null : !anthropic ? (
          <ProviderAccessRows
            access={access}
            provider={
              upstream.kind === 'openai_api_key'
                ? 'openai'
                : vertex
                  ? 'vertex'
                  : 'gemini'
            }
            vertex={vertex ? upstream.vertex : null}
            onOpenOpenaiReporting={onOpenOpenaiReporting}
          />
        ) : keyUsable ? (
          <>
            {editing && orgScoped ? (
              <WorkspaceEditor
                upstream={upstream}
                access={access}
                onClose={() => setEditing(false)}
              />
            ) : (
              <ValueRow
                label="Workspace"
                editLabel="Edit workspace"
                onEdit={
                  orgScoped && canChangeWorkspace
                    ? () => setEditing(true)
                    : undefined
                }
                value={
                  ws.mode === 'required' ? (
                    <span className="text-warn-text">Not chosen</span>
                  ) : (
                    (ws.name ?? shortId ?? 'Unknown')
                  )
                }
                note={
                  ws.mode === 'bound'
                    ? 'fixed by the key'
                    : ws.name
                      ? shortId
                      : undefined
                }
              />
            )}
            <UsageRow>
              <ValueRow
                label="Usage figures"
                editLabel="Usage figures"
                value={usageValue}
                note={usageNote}
              />
            </UsageRow>
          </>
        ) : null}
      </div>
    </DetailSection>
  );
}

/** "Get reported usage" on the Usage tab leads here and focuses the row. */
function UsageRow({ children }: { children: ReactNode }) {
  return (
    <div
      data-testid="api-key-usage-mode"
      tabIndex={-1}
      className="rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
    >
      {children}
    </div>
  );
}

function ProviderAccessRows({
  access,
  provider,
  vertex,
  onOpenOpenaiReporting,
}: {
  access: ApiKeyAccess;
  provider: 'openai' | 'gemini' | 'vertex';
  vertex: Upstream['vertex'];
  onOpenOpenaiReporting?: () => void;
}) {
  const state = access.provider_report_state;
  const projectId = vertex?.project_id ?? access.project_id;
  const projectNote =
    access.project_source === 'configured'
      ? 'as entered, not checked with the key'
      : access.project_source === 'admin_resolved'
        ? 'confirmed by OpenAI'
        : access.project_source === 'unverified'
          ? 'not checked'
          : undefined;
  const canReport = provider === 'openai';
  const value = !canReport
    ? 'Estimated by cc-lb'
    : state === 'reported'
      ? 'Reported by OpenAI'
      : state === 'stale'
        ? 'Last report from OpenAI'
        : state == null
          ? 'Unknown'
          : 'Estimated by cc-lb';
  const note =
    provider === 'vertex'
      ? 'Vertex AI keys have no usage reports. Only requests through cc-lb are counted.'
      : provider === 'gemini'
        ? 'Google AI Studio keys have no usage reports. Only requests through cc-lb are counted.'
        : state === 'reported'
          ? 'text generation and its cost, for this project'
          : state === 'stale'
            ? 'the latest refresh did not succeed'
            : state === 'denied'
              ? 'The OpenAI reporting key may not read usage and costs.'
              : state === 'not_applicable'
                ? 'Reports do not cover this upstream.'
                : state == null
                  ? 'The key check does not test access to reports.'
                  : state === 'not_configured'
                    ? 'OpenAI only reports usage to an organization admin key.'
                    : 'Reports are not available right now.';
  const actionable =
    canReport && (state === 'not_configured' || state === 'denied');
  return (
    <>
      <ValueRow
        label="Project"
        editLabel="Project"
        value={
          vertex?.express ? 'Express, no project' : (projectId ?? 'Unknown')
        }
        note={vertex?.express ? undefined : projectNote}
      />
      {vertex?.location ? (
        <ValueRow
          label="Location"
          editLabel="Location"
          value={vertex.location}
        />
      ) : null}
      {provider === 'vertex' ? (
        <ValueRow
          label="What this key can do"
          editLabel="What this key can do"
          value="Generate, stream and count tokens"
          note="Caching, the model list and Live need a Google credential."
        />
      ) : null}
      <UsageRow>
        <ValueRow
          label="Usage figures"
          editLabel="Usage figures"
          value={
            state === 'denied' || state === 'failed' ? (
              <span className="text-warn-text">{value}</span>
            ) : (
              value
            )
          }
          note={
            <span className="inline-flex flex-wrap items-center gap-x-2">
              {note}
              {actionable && onOpenOpenaiReporting ? (
                <SdkButton
                  type="button"
                  className={cx(ANCHOR_CLASS, 'rounded-xs')}
                  onClick={onOpenOpenaiReporting}
                >
                  Get reported usage
                </SdkButton>
              ) : null}
            </span>
          }
        />
      </UsageRow>
    </>
  );
}

/** The workspace editor (org-scoped keys); mounted only while choosing. */
function WorkspaceEditor({
  upstream,
  access,
  onClose,
}: {
  upstream: Upstream;
  access: ApiKeyAccess;
  onClose: () => void;
}) {
  const ws = access.workspace;
  const [draft, setDraft] = useState(
    ws.mode === 'selected' ? (ws.id ?? '') : '',
  );
  // The revision the draft was opened against. Saving with the refreshed
  // prop's revision would let this draft overwrite another admin's change;
  // the opening revision makes the server answer stale_revision instead.
  const [draftRevision] = useState(upstream.spec_revision);
  const [error, setError] = useState<string | null>(null);
  /** Typing the id instead, after the list failed to load. */
  const [manualEntry, setManualEntry] = useState(false);
  const update = useUpdateUpstream({ inlineError: true });
  // Listing runs against the stored key, only while choosing.
  const listQ = useUpstreamWorkspaces(
    access.workspace_list === 'ok' ? upstream.id : null,
  );
  const listed = listQ.data?.status === 'ok' ? listQ.data.workspaces : null;
  /** The list endpoint's own refusal (`denied` / `not_applicable`), if any. */
  const listRefused =
    listQ.data && listQ.data.status !== 'ok' ? listQ.data.status : null;
  const manual =
    manualEntry || access.workspace_list !== 'ok' || listRefused !== null;
  const listFailed = !manual && listQ.isError;

  const apply = (id: string | null, onSaved: (updated: Upstream) => void) => {
    update.mutate(
      {
        id: upstream.id,
        body: { workspace_id: id },
        spec_revision: draftRevision,
      },
      {
        onSuccess: onSaved,
        onError: (e) => {
          // §5 codes from the server's re-probe; status alone can't tell a
          // malformed id from one the key can't see.
          const code = e instanceof ApiError ? e.code : null;
          setError(
            isStaleRevision(e)
              ? STALE_EDITOR_MESSAGE
              : code === 'workspace_id_malformed'
                ? 'Workspace IDs start with wrkspc_.'
                : code === 'workspace_not_found'
                  ? `This key can't see workspace ${id}. Check the ID, or whether the key's account has access.`
                  : code === 'key_invalid'
                    ? 'Anthropic rejected the stored key. Replace it, then pick a workspace.'
                    : code === 'probe_unreachable'
                      ? `Couldn't reach ${isAnthropicBaseUrl(upstream.base_url ?? '') ? 'Anthropic' : 'your endpoint'}. Save again to check the workspace.`
                      : errorMessage(e),
          );
        },
      },
    );
  };

  const save = () => {
    // One re-probe per save: Enter in the id field must not repeat the PUT.
    if (update.isPending) return;
    const id = draft.trim();
    if (!id.startsWith('wrkspc_')) {
      setError('Workspace IDs start with wrkspc_.');
      return;
    }
    const previous = ws.mode === 'selected' ? (ws.id ?? null) : null;
    const label =
      listed?.find((w) => w.id === id)?.name ?? shortWorkspaceId(id);
    apply(id, (updated) => {
      onClose();
      // `workspace_id: null` would keep the new id, and an org-scoped key
      // cannot be cleared, so undo exists only back to a previous id.
      if (previous === null) {
        toast.success(`Workspace set to ${label}`);
        return;
      }
      undoToast({
        message: `Workspace set to ${label}`,
        // The server re-probes the previous id; this mutation is inline-error
        // (no global toast) and the editor is closed — unmounted, so a
        // per-call `onError` would never fire. The promise outlives it.
        onUndo: () =>
          update
            .mutateAsync({
              id: upstream.id,
              body: { workspace_id: previous },
              spec_revision: updated.spec_revision,
            })
            .catch((e: unknown) => {
              toast.error(
                `Undo failed: ${errorMessage(e)}. Edit the workspace to pick the previous one.`,
              );
            }),
      });
    });
  };
  const saved = ws.mode === 'selected' ? (ws.id ?? '') : '';
  const guard = useDirtyGuard({
    dirty: draft.trim() !== saved,
    onDiscard: onClose,
    searchKeys: ['selectedId', 'view'],
  });
  const editor = (
    <div className="flex max-w-lg flex-col gap-2">
      {manual ? (
        <>
          <Input
            aria-label="Workspace ID"
            aria-invalid={error ? true : undefined}
            className={cx(
              INPUT_SM_CLASS,
              'font-mono aria-busy:cursor-progress',
            )}
            value={draft}
            autoFocus
            spellCheck={false}
            placeholder="wrkspc_…"
            // Read-only, not disabled, while the save runs: focus stays put.
            readOnly={update.isPending}
            aria-busy={update.isPending || undefined}
            onChange={(e) => {
              setDraft(e.target.value);
              setError(null);
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') save();
            }}
          />
          <WorkspaceIdHelp list={listRefused ?? access.workspace_list} />
        </>
      ) : listFailed ? (
        <Notice
          tone="warning"
          role="alert"
          action={
            <>
              <Button
                loading={listQ.isFetching}
                onClick={() => void listQ.refetch()}
              >
                Retry
              </Button>
              <Button variant="ghost" onClick={() => setManualEntry(true)}>
                Enter ID
              </Button>
            </>
          }
        >
          Couldn't load workspaces: {errorMessage(listQ.error)}
        </Notice>
      ) : (
        <Select
          aria-label="Workspace"
          className="w-full"
          value={draft}
          placeholder={listQ.isPending ? 'Loading workspaces…' : 'Select…'}
          disabled={listQ.isPending}
          aria-invalid={error ? true : undefined}
          options={(listed ?? []).map((w) => ({
            value: w.id,
            label: w.name,
            hint: (
              <span className="font-mono text-caption">
                {shortWorkspaceId(w.id)}
              </span>
            ),
          }))}
          onChange={(value) => {
            setDraft(value);
            setError(null);
          }}
        />
      )}
      {error ? (
        <p role="alert" className="text-body-sm text-danger-text">
          {error}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="primary"
          loading={update.isPending}
          disabled={draft.trim() === '' || draft.trim() === saved}
          onClick={save}
        >
          {update.isPending ? 'Checking…' : 'Save workspace'}
        </Button>
        <Button disabled={update.isPending} onClick={onClose}>
          Cancel
        </Button>
      </div>
    </div>
  );
  return (
    <>
      <ValueRow
        label="Workspace"
        value={null}
        editLabel="Edit workspace"
        editor={editor}
      />
      <DirtyGuardDialog
        guard={guard}
        subject={`the workspace of ${upstream.name}`}
      />
    </>
  );
}
