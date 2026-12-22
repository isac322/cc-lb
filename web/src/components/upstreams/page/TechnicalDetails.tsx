import { sourceWords } from '../../../lib/limitNames';
import { isOAuthUpstreamKind, upstreamKindLabel } from '../../../lib/providers';
import { useUpstreamOAuthStatus } from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { RelativeTime } from '../../ui/RelativeTime';
import { selectCodexCredits } from '../codexCredits';
import { useQuotaLatest } from './useQuotaLatest';

const Code = ({ children }: { children: string }) => (
  <span className="font-mono text-data font-normal break-all">{children}</span>
);

/** Names and values as the server keeps them. */
export function TechnicalDetails({
  state,
  applyError,
}: {
  state: UpstreamState;
  applyError: string | null;
}) {
  const { upstream, faults, limits } = state;
  const oauth = useUpstreamOAuthStatus(
    isOAuthUpstreamKind(upstream.kind) ? upstream.id : null,
  );
  const latest = useQuotaLatest();
  const windows = latest.byId.get(upstream.id)?.windows ?? [];
  const scopes = oauth.data?.scopes ?? [];
  const appliedAt = upstream.status.last_apply_at_unix_secs;
  const codes = new Set(
    [
      applyError,
      ...faults.map((fault) => fault.detail),
      upstream.api_key_access?.last_error,
    ].filter((code) => code != null),
  );
  const bySource = new Map<string, string[]>();
  for (const { name, source } of limits) {
    if (!source) continue;
    const words = sourceWords(source);
    bySource.set(words, [...(bySource.get(words) ?? []), name.full]);
  }
  const credits =
    upstream.kind === 'openai_oauth'
      ? selectCodexCredits(
          windows,
          latest.maxStalenessSecs,
          Date.now() + latest.clockOffsetMillis,
        )
      : null;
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
        {codes.size > 0 ? (
          <ValueRow
            label={codes.size === 1 ? 'Error code' : 'Error codes'}
            value={
              <span className="flex flex-col gap-0.5">
                {[...codes].map((code) => (
                  <Code key={code}>{code}</Code>
                ))}
              </span>
            }
          />
        ) : null}
        {bySource.size > 0 ? (
          <ValueRow
            label="Limit readings"
            value={
              bySource.size === 1 ? (
                sentenceCase([...bySource.keys()][0] ?? '')
              ) : (
                <span className="flex flex-col gap-0.5">
                  {[...bySource].map(([source, names]) => (
                    <span key={source}>
                      {sentenceCase(source)}: {names.join('; ')}
                    </span>
                  ))}
                </span>
              )
            }
          />
        ) : null}
        {credits ? (
          <ValueRow
            label="Credit readings"
            value={
              credits.balanceSource === null ||
              credits.balanceSource === credits.statusSource
                ? credits.statusSource
                : `Balance: ${credits.balanceSource}; availability: ${credits.statusSource}`
            }
          />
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

const sentenceCase = (text: string) =>
  text.charAt(0).toUpperCase() + text.slice(1);
