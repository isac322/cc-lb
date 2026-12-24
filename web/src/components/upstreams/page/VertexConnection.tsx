import { KeyRound } from 'lucide-react';
import { apiKeyAccessOf } from '../../../lib/api';
import {
  classifyVertexCredential,
  isMissingCredentialError,
} from '../../../lib/providers';
import type { Upstream } from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailFacts, DetailSection } from '../../ui/DetailPane';
import { Button } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  CONNECTION_ANCHOR,
  ConnectionBadge,
  ConnectionProblem,
  useConnectionFault,
} from '../ConnectionFault';
import { apiKeyRemediationMessage } from '../connect/apiKeyCopy';
import { EndpointRow } from '../EndpointRow';
import { Fact } from '../Fact';

/** How a Vertex AI upstream with a stored Google credential signs in. */
export function VertexConnection({
  upstream,
  applyError,
  mayReplace,
  mayEditTarget,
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
  onReplace: () => void;
  /** Left out while workload identity is not available. */
  onSwitchToWif: (() => void) | undefined;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
}) {
  const access = apiKeyAccessOf(upstream);
  const health = classifyVertexCredential(applyError);
  const installed = upstream.api_key_access != null;
  const remediation = apiKeyRemediationMessage(access?.last_error);
  const lastError = remediation ?? applyError;
  const fault = useConnectionFault(upstream);
  const missing = isMissingCredentialError(applyError);
  const askTo = (task: string) =>
    `Ask someone who can edit upstreams to ${task}.`;
  const problem = missing
    ? mayReplace
      ? null
      : askTo('add a credential')
    : health === 'rejected'
      ? mayReplace
        ? null
        : askTo('replace the credential')
      : applyError && health === 'ok'
        ? 'cc-lb could not load this upstream with its current settings.'
        : lastError
          ? 'The credential could not be used for the latest request.'
          : null;
  const vertex = upstream.vertex;
  return (
    <DetailSection
      title="Connection"
      titleAddon={
        <ConnectionBadge
          upstream={upstream}
          fault={fault}
          healthy={
            access?.verified
              ? { tone: 'ok', label: 'Credential accepted' }
              : { tone: 'neutral', label: 'Not checked yet' }
          }
        />
      }
      description={
        access?.checked_at_unix_secs != null ? (
          <>
            checked <RelativeTime ts={access.checked_at_unix_secs * 1000} />
          </>
        ) : undefined
      }
      {...CONNECTION_ANCHOR}
      action={
        mayReplace ? (
          <>
            {onSwitchToWif ? (
              <Button variant="ghost" onClick={onSwitchToWif}>
                Switch to workload identity
              </Button>
            ) : null}
            <Button
              variant={
                missing || health === 'rejected' ? 'primary' : 'secondary'
              }
              iconLeft={<KeyRound />}
              onClick={onReplace}
            >
              {installed && !missing ? 'Replace credential' : 'Add credential'}
            </Button>
          </>
        ) : undefined
      }
    >
      <ConnectionProblem code={fault?.detail ?? applyError}>
        {[problem, remediation].filter(Boolean).join(' ')}
      </ConnectionProblem>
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
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
      </div>
    </DetailSection>
  );
}
