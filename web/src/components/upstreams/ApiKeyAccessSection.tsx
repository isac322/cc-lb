// Provider-native key verification, project provenance and reporting access.
// Anthropic keeps its workspace controls; other providers show serving-key
// access separately from administrator reporting capability.

import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { KeyRound } from 'lucide-react';
import { type ReactNode, useState } from 'react';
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
import {
  Button,
  cx,
  INPUT_SM_CLASS,
  Notice,
  StatusBadge,
} from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { Select } from '../ui/Select';
import { apiKeyNoticeOf, apiKeyUsable } from './ApiKeyNotice';
import {
  CONNECTION_ANCHOR,
  ConnectionBadge,
  ConnectionProblem,
  useConnectionFault,
} from './ConnectionFault';
import {
  apiKeyRemediationMessage,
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
  const fault = useConnectionFault(upstream);
  if (access === null) return null;
  const ws = access.workspace;
  const orgScoped = access.key_class === 'org_scoped';
  const foreignBase = !isAnthropicBaseUrl(upstream.base_url ?? '');
  /** A rejected or unchecked key has no capabilities worth listing. */
  const keyUsable = apiKeyUsable(access);
  // The pane key notice owns the action that fixes its state.
  const notice = apiKeyNoticeOf(access);
  const checkDue = notice === 'never_checked' || notice === 'check_failed';
  const recheckNow = () => recheck.mutate(upstream.id);

  // No key is saved at all: there is nothing to replace or check.
  const missing = isMissingCredentialError(upstream.status.last_apply_error);
  const applyError = upstream.status.last_apply_error;
  const remediation = apiKeyRemediationMessage(access.last_error);
  const askTo = (task: string) =>
    `Ask someone who can edit upstreams to ${task}.`;
  const problem = missing
    ? canReplace
      ? null
      : askTo('add a key')
    : notice === 'rejected'
      ? canReplace
        ? remediation
        : askTo('replace it')
      : notice === 'never_checked'
        ? canRecheck
          ? null
          : askTo('check it')
        : notice === 'check_failed' || access.last_error
          ? (remediation ?? (canRecheck ? null : askTo('check it again')))
          : applyError
            ? 'cc-lb could not load this upstream with its current settings.'
            : null;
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
    ? ['Reports stopped', 'showing the last report']
    : access.usage_report === 'ok'
      ? [
          <StatusBadge key="v" tone="ok" label="Reported by Anthropic" />,
          usageAttribution === 'workspace'
            ? 'for the whole workspace'
            : undefined,
        ]
      : [
          'Estimated',
          foreignBase ? (
            canReplace ? (
              <span key="n" className="inline-flex flex-wrap gap-x-1">
                {textAction("Use Anthropic's endpoint", () =>
                  setEndpointEditing(true),
                )}{' '}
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
              )}{' '}
              to {fix.result}
              {!fix.inApp && canRecheck && !recheck.isPending
                ? textAction('Re-check', recheckNow)
                : null}
            </span>
          ),
        ];

  const shortId = ws.id ? (
    <span title={ws.id}>{shortWorkspaceId(ws.id)}</span>
  ) : null;
  const showRecheck = !missing && canRecheck;
  const showSwitch = onSwitchToWif !== undefined && canReplace;

  return (
    <DetailSection
      title="Connection"
      titleAddon={
        <ConnectionBadge
          upstream={upstream}
          fault={fault}
          healthy={
            missing
              ? { tone: 'neutral', label: 'No key' }
              : access.inference === 'denied'
                ? { tone: 'neutral', label: 'Key rejected' }
                : access.verified
                  ? { tone: 'ok', label: `Accepted by ${vendor}` }
                  : { tone: 'neutral', label: 'Not verified' }
          }
        />
      }
      description={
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
      data-testid="api-key-access"
      {...CONNECTION_ANCHOR}
      action={
        <>
          {showSwitch ? (
            <Button variant="ghost" onClick={onSwitchToWif}>
              Switch to workload identity
            </Button>
          ) : null}
          {showRecheck ? (
            <Button
              variant={checkDue ? 'primary' : 'secondary'}
              loading={recheck.isPending}
              onClick={recheckNow}
            >
              {recheck.isPending ? 'Checking…' : 'Re-check'}
            </Button>
          ) : null}
          {canReplace ? (
            <Button
              variant={
                missing || notice === 'rejected' ? 'primary' : 'secondary'
              }
              iconLeft={<KeyRound />}
              onClick={onReplace}
            >
              {missing ? 'Add key' : 'Replace key'}
            </Button>
          ) : null}
        </>
      }
    >
      <ConnectionProblem code={fault?.detail ?? applyError}>
        {problem}
      </ConnectionProblem>
      {recheck.error ? (
        <p role="alert" className="max-w-[65ch] text-body text-text">
          The check did not run: {errorMessage(recheck.error)}
        </p>
      ) : null}
      <div>
        <EndpointRow
          upstream={upstream}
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
            onEditTarget={
              vertex && (canReplace || canEditVertexTarget)
                ? onReplace
                : undefined
            }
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
                  ws.mode === 'required'
                    ? 'Not chosen'
                    : (ws.name ?? shortId ?? 'Unknown')
                }
                note={
                  ws.mode === 'required'
                    ? 'choose the workspace requests are billed to'
                    : ws.mode === 'bound'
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

/** "Get reported usage" in the usage figures leads here and focuses the row. */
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
  onEditTarget,
  onOpenOpenaiReporting,
}: {
  access: ApiKeyAccess;
  provider: 'openai' | 'gemini' | 'vertex';
  vertex: Upstream['vertex'];
  /** Opens the dialog that holds a Vertex key's project and location. */
  onEditTarget?: () => void;
  onOpenOpenaiReporting?: () => void;
}) {
  const state = access.provider_report_state;
  const projectId = vertex?.project_id ?? access.project_id;
  const projectNote =
    access.project_source === 'configured'
      ? 'not checked'
      : access.project_source === 'admin_resolved'
        ? 'confirmed by OpenAI'
        : access.project_source === 'unverified'
          ? 'not checked'
          : undefined;
  const canReport = provider === 'openai';
  const value = !canReport
    ? 'Estimated'
    : state === 'reported'
      ? 'Reported by OpenAI'
      : state === 'stale'
        ? 'Last report from OpenAI'
        : state == null
          ? 'Unknown'
          : 'Estimated';
  const note =
    provider === 'vertex'
      ? 'Vertex AI keys have no usage reports.'
      : provider === 'gemini'
        ? 'Google AI Studio keys have no usage reports.'
        : state === 'reported'
          ? undefined
          : state === 'stale'
            ? 'the latest refresh did not succeed'
            : state === 'denied'
              ? 'The OpenAI reporting key may not read usage and costs.'
              : state === 'not_applicable'
                ? undefined
                : state == null
                  ? undefined
                  : state === 'not_configured'
                    ? 'OpenAI only reports usage to an organization admin key.'
                    : 'Reports are not available right now.';
  const actionable =
    canReport && (state === 'not_configured' || state === 'denied');
  return (
    <>
      <ValueRow
        label={vertex ? 'Project and location' : 'Project'}
        editLabel="Edit project and location"
        value={
          vertex?.express ? 'Express, no project' : (projectId ?? 'Unknown')
        }
        note={
          vertex?.express
            ? undefined
            : [vertex?.location, projectNote].filter(Boolean).join(', ') ||
              undefined
        }
        onEdit={vertex?.express ? undefined : onEditTarget}
      />
      {provider === 'vertex' ? (
        <ValueRow
          label="What this key can do"
          value="Generate, stream and count tokens"
          note="Caching, model list and Live need a Google credential."
        />
      ) : null}
      <UsageRow>
        <ValueRow
          label="Usage figures"
          editLabel="Usage figures"
          value={
            state === 'reported' ? (
              <StatusBadge tone="ok" label={value} />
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
    <div className="flex max-w-form flex-col gap-2">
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
