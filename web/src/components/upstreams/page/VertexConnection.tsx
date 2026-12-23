import { apiKeyAccessOf } from '../../../lib/api';
import {
  classifyVertexCredential,
  isMissingCredentialError,
} from '../../../lib/providers';
import type { Upstream } from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailFacts, DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Button, StatusBadge } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { apiKeyRemediationMessage } from '../connect/apiKeyCopy';
import { EndpointRow } from '../EndpointRow';
import { Fact } from '../Fact';

/** How a Vertex AI upstream with a stored Google credential signs in. */
export function VertexConnection({
  upstream,
  applyError,
  mayReplace,
  mayEditTarget,
  wifSwitchDisabledHint,
  onReplace,
  onSwitchToWif,
  endpointEditing,
  onEndpointEditingChange,
}: {
  upstream: Upstream;
  applyError: string | null;
  mayReplace: boolean;
  /** Project and location only, for roles that may not touch the credential. */
  mayEditTarget: boolean;
  wifSwitchDisabledHint: string | undefined;
  onReplace: () => void;
  onSwitchToWif: () => void;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
}) {
  const access = apiKeyAccessOf(upstream);
  const health = classifyVertexCredential(applyError);
  const installed = upstream.api_key_access != null;
  const lastError =
    apiKeyRemediationMessage(access?.last_error) ??
    (isMissingCredentialError(applyError) ? null : applyError);
  const status =
    health === 'rejected'
      ? ({ tone: 'danger', label: 'Rejected by Google' } as const)
      : health === 'warning'
        ? ({ tone: 'warn', label: 'Last check failed' } as const)
        : !installed
          ? ({ tone: 'danger', label: 'No credential saved' } as const)
          : access?.verified
            ? ({ tone: 'ok', label: 'Credential accepted' } as const)
            : ({ tone: 'neutral', label: 'Not checked yet' } as const);
  const vertex = upstream.vertex;
  return (
    <DetailSection
      title="Connection"
      titleAddon={
        <>
          <span role="status">
            <StatusBadge tone={status.tone} label={status.label} />
          </span>
          <HelpIcon
            label="Vertex credential security"
            text="The Google credential is stored encrypted and never shown again. Use a least-privilege service account with Vertex AI User (roles/aiplatform.user) and permission to use the quota project."
          />
        </>
      }
      description={
        access?.checked_at_unix_secs != null ? (
          <>
            checked <RelativeTime ts={access.checked_at_unix_secs * 1000} />
          </>
        ) : undefined
      }
      action={
        mayReplace && !wifSwitchDisabledHint ? (
          <Button variant="ghost" onClick={onSwitchToWif}>
            Switch to workload identity
          </Button>
        ) : undefined
      }
    >
      <div>
        <DetailFacts className="pb-4">
          <Fact
            label="Credential type"
            value={
              vertex?.credential_type?.replaceAll('_', ' ') ?? 'Not reported'
            }
          />
          <Fact
            label="Quota project"
            value={vertex?.quota_project_id ?? 'Not set'}
          />
          {lastError ? <Fact label="Last error" value={lastError} /> : null}
        </DetailFacts>
        <ValueRow
          label="Project and location"
          editLabel="Edit project and location"
          value={vertex?.project_id ?? 'Not set'}
          note={vertex?.location ?? 'global'}
          onEdit={mayReplace || mayEditTarget ? onReplace : undefined}
        />
        <EndpointRow
          upstream={upstream}
          kind="credential"
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
        {mayReplace && wifSwitchDisabledHint ? (
          <ValueRow
            label="Workload identity"
            value="Not available"
            note={wifSwitchDisabledHint}
          />
        ) : null}
      </div>
    </DetailSection>
  );
}
