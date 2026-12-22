import { KeyRound } from 'lucide-react';
import { apiKeyAccessOf } from '../../../lib/api';
import {
  classifyVertexCredential,
  isMissingCredentialError,
} from '../../../lib/providers';
import type { Upstream } from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Button } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { apiKeyRemediationMessage } from '../connect/apiKeyCopy';
import { EndpointRow } from '../EndpointRow';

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
      ? { className: 'text-danger-text', label: 'Rejected by Google' }
      : health === 'warning'
        ? { className: 'text-warn-text', label: 'Last check failed' }
        : {
            className: undefined,
            label: !installed
              ? 'None saved'
              : access?.verified
                ? 'Accepted'
                : 'Not checked yet',
          };
  const vertex = upstream.vertex;
  return (
    <DetailSection
      title="Connection"
      titleAddon={
        <HelpIcon
          label="Vertex credential security"
          text="The Google credential is stored encrypted and never shown again. Use a least-privilege service account with Vertex AI User (roles/aiplatform.user) and permission to use the quota project."
        />
      }
      action={
        mayReplace ? (
          <>
            <Button
              variant="ghost"
              disabled={wifSwitchDisabledHint !== undefined}
              aria-describedby={
                wifSwitchDisabledHint ? 'vertex-wif-reason' : undefined
              }
              onClick={onSwitchToWif}
            >
              Switch to workload identity
            </Button>
            <Button iconLeft={<KeyRound />} onClick={onReplace}>
              {installed ? 'Replace credential' : 'Add credential'}
            </Button>
          </>
        ) : mayEditTarget ? (
          <Button onClick={onReplace}>Edit project and location</Button>
        ) : undefined
      }
    >
      {mayReplace && wifSwitchDisabledHint ? (
        <p id="vertex-wif-reason" className="text-body-sm text-text-faint">
          Workload identity is not available: {wifSwitchDisabledHint}
        </p>
      ) : null}
      <div>
        <ValueRow
          label="Google credential"
          value={
            <span role="status" className={status.className}>
              {status.label}
            </span>
          }
          note={
            access?.checked_at_unix_secs != null ? (
              <>
                checked <RelativeTime ts={access.checked_at_unix_secs * 1000} />
              </>
            ) : undefined
          }
        />
        <ValueRow
          label="Credential type"
          value={
            vertex?.credential_type?.replaceAll('_', ' ') ?? 'Not reported'
          }
        />
        <ValueRow label="Project" value={vertex?.project_id ?? 'Not set'} />
        <ValueRow label="Location" value={vertex?.location ?? 'global'} />
        <ValueRow
          label="Quota project"
          value={vertex?.quota_project_id ?? 'Not set'}
        />
        {lastError ? <ValueRow label="Last error" value={lastError} /> : null}
        <EndpointRow
          upstream={upstream}
          kind="credential"
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
      </div>
    </DetailSection>
  );
}
