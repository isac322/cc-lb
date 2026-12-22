import { isOAuthUpstreamKind, upstreamKindLabel } from '../../../lib/providers';
import { type Upstream, useUpstreamOAuthStatus } from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { RelativeTime } from '../../ui/RelativeTime';

const Code = ({ children }: { children: string }) => (
  <span className="font-mono text-data font-normal break-all">{children}</span>
);

/** Names and values as the server keeps them. */
export function TechnicalDetails({
  upstream,
  applyError,
}: {
  upstream: Upstream;
  applyError: string | null;
}) {
  const oauth = useUpstreamOAuthStatus(
    isOAuthUpstreamKind(upstream.kind) ? upstream.id : null,
  );
  const scopes = oauth.data?.scopes ?? [];
  const appliedAt = upstream.status.last_apply_at_unix_secs;
  return (
    <DetailSection
      collapsible
      title="Technical details"
      description={upstreamKindLabel(upstream.kind, upstream.credential_mode)}
    >
      <div>
        <ValueRow label="Upstream ID" value={<Code>{upstream.id}</Code>} />
        <ValueRow label="Kind" value={<Code>{upstream.kind}</Code>} />
        <ValueRow label="Revision" value={upstream.spec_revision} />
        {appliedAt != null ? (
          <ValueRow
            label="Last applied"
            value={<RelativeTime ts={appliedAt * 1000} />}
          />
        ) : null}
        {applyError ? (
          <ValueRow label="Last error" value={<Code>{applyError}</Code>} />
        ) : null}
        {scopes.length > 0 ? (
          <ValueRow
            label="Token scopes"
            value={<Code>{scopes.join(', ')}</Code>}
          />
        ) : null}
      </div>
    </DetailSection>
  );
}
