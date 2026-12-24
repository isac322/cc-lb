import { KeyRound } from 'lucide-react';
import type { ReactNode } from 'react';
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
import { credentialHealth } from '../connectionHealth';
import { Fact } from '../Fact';
import { FallbackLocationsRow } from '../FallbackLocations';
import { SwitchToWif } from '../SwitchToWif';

/** How a Vertex AI upstream with a stored Google credential signs in. */
export function VertexConnection({
  upstream,
  applyError,
  mayReplace,
  mayEditTarget,
  onReplace,
  onSwitchToWif,
  wifBlocked,
  endpoint,
  details,
}: {
  upstream: Upstream;
  applyError: string | null;
  mayReplace: boolean;
  /** Project and location only, for roles that may not touch the credential. */
  mayEditTarget: boolean;
  onReplace: () => void;
  onSwitchToWif: () => void;
  /** Why the server cannot take that switch now. */
  wifBlocked?: string;
  /** The endpoint row; the page holds its editing state. */
  endpoint: ReactNode;
  details?: ReactNode;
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
          healthy={credentialHealth(upstream)}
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
            <SwitchToWif onSwitch={onSwitchToWif} blocked={wifBlocked} />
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
      <ConnectionProblem>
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
            value={
              vertex?.quota_project_id == null
                ? 'Not set'
                : vertex.quota_project_id === vertex.project_id
                  ? 'Same project'
                  : vertex.quota_project_id
            }
          />
        </DetailFacts>
        <ValueRow
          label="Location"
          editLabel="Edit project and location"
          value={vertex?.location ?? 'global'}
          // The header names the project.
          note={vertex?.project_id ? undefined : 'no project set'}
          onEdit={mayReplace || mayEditTarget ? onReplace : undefined}
        />
        <FallbackLocationsRow
          upstream={upstream}
          onEdit={mayReplace || mayEditTarget ? onReplace : undefined}
        />
        {endpoint}
        {details}
      </div>
    </DetailSection>
  );
}
