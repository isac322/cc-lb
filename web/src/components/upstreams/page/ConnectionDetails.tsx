import { Check, ChevronRight, Copy } from 'lucide-react';
import { apiKeyAccessOf, isPermissionDenied } from '../../../lib/api';
import { sourceWords } from '../../../lib/limitNames';
import { isOAuthUpstreamKind } from '../../../lib/providers';
import {
  type Upstream,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { useCopyButton } from '../../../lib/useCopyButton';
import { ValueRow } from '../../kit/ValueRow';
import { IconButton } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { apiKeyUsable } from '../ApiKeyNotice';
import { selectCodexCredits } from '../codexCredits';
import { exchangeSummary, type MachineId } from '../wifExchange';
import { useQuotaLatest } from './useQuotaLatest';

const Code = ({ children }: { children: string }) => (
  <span className="font-mono text-data font-normal break-all">{children}</span>
);

function IdRow({ label, value }: MachineId) {
  const { copied, copy } = useCopyButton();
  const Icon = copied ? Check : Copy;
  return (
    <ValueRow
      label={label}
      value={
        <span className="inline-flex max-w-full items-center gap-1">
          <Code>{value}</Code>
          <IconButton
            label={`Copy ${label}`}
            className="-my-3 shrink-0 lg:-my-1.5"
            onClick={() => void copy(value, label)}
          >
            <Icon aria-hidden="true" strokeWidth={1.75} />
          </IconButton>
        </span>
      }
    />
  );
}

/** The workspace of a key or identity that already goes by its name. */
function workspaceId(upstream: Upstream): string | null {
  const { wif_config: wif, wif_principal: principal } = upstream;
  if (upstream.credential_mode === 'wif') {
    return (
      principal?.workspace?.id ??
      (wif?.exchange.kind === 'anthropic_rfc7523'
        ? (wif.exchange.workspace_id ?? null)
        : null)
    );
  }
  if (upstream.kind !== 'anthropic_api_key') return null;
  const access = apiKeyAccessOf(upstream);
  return apiKeyUsable(access) && access?.workspace.name
    ? (access.workspace.id ?? null)
    : null;
}

function wifIds({ wif_config: wif, vertex, kind }: Upstream): MachineId[] {
  if (!wif) return [];
  const { ids, audience } = exchangeSummary(wif);
  const { exchange } = wif;
  const quotaProject =
    (exchange.kind === 'google_sts' ||
    exchange.kind === 'google_direct_metadata'
      ? exchange.quota_project_id
      : null) ?? vertex?.quota_project_id;
  return [
    ...ids,
    ...(quotaProject &&
    (kind !== 'vertex_credential' || quotaProject !== vertex?.project_id)
      ? [{ label: 'Quota project', value: quotaProject }]
      : []),
    { label: 'Token audience', value: audience },
  ];
}

/** Names, IDs and codes as the server keeps them, closed under Connection. */
export function ConnectionDetails({
  state,
  applyError,
}: {
  state: UpstreamState;
  applyError: string | null;
}) {
  const { upstream, faults, limits } = state;
  const accountId = isOAuthUpstreamKind(upstream.kind) ? upstream.id : null;
  const oauth = useUpstreamOAuthStatus(accountId);
  const account = useUpstreamSubscriptionMetadata(accountId);
  const latest = useQuotaLatest();
  const appliedAt = upstream.status.last_apply_at_unix_secs;
  const isWif = upstream.credential_mode === 'wif';
  const scopes =
    (isWif ? upstream.wif_principal?.scopes : oauth.data?.scopes) ?? [];
  const workspace =
    workspaceId(upstream) ??
    (upstream.kind === 'openai_oauth' ? account.data?.account_id : null);
  const billing = faults.find(({ code }) => code === 'billing_stopped');
  const codes = new Set(
    [
      ...faults.map(({ detail }) => detail),
      applyError,
      upstream.api_key_access?.last_error,
      // Reads whose failure Connection reports in words.
      ...[oauth, account].map(({ data, error }) =>
        data === undefined && error && !isPermissionDenied(error)
          ? error.message
          : null,
      ),
    ].filter(
      (code): code is string =>
        // The billing section shows its own.
        !!code && code !== billing?.detail,
    ),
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
          latest.byId.get(upstream.id)?.windows ?? [],
          latest.maxStalenessSecs,
          Date.now() + latest.clockOffsetMillis,
        )
      : null;

  return (
    <details data-testid="connection-details" className="group/details">
      <summary className="-ml-0.5 flex min-h-11 w-fit cursor-pointer list-none items-center gap-1 rounded-xs text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8 [&::-webkit-details-marker]:hidden">
        <ChevronRight
          aria-hidden="true"
          strokeWidth={1.75}
          className="size-3.5 transition-transform group-open/details:rotate-90 motion-reduce:transition-none"
        />
        Details
      </summary>
      <div className="border-t border-subtle">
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
        <IdRow label="Upstream ID" value={upstream.id} />
        {workspace ? <IdRow label="Workspace ID" value={workspace} /> : null}
        {wifIds(upstream).map((id) => (
          <IdRow key={id.label} {...id} />
        ))}
        {scopes.length > 0 || (isWif && upstream.wif_principal) ? (
          <ValueRow
            label={isWif ? 'Granted scopes' : 'Token scopes'}
            value={
              scopes.length > 0 ? <Code>{scopes.join(', ')}</Code> : 'None'
            }
          />
        ) : null}
        <ValueRow label="Kind" value={<Code>{upstream.kind}</Code>} />
        <ValueRow label="Revision" value={upstream.spec_revision} />
        {appliedAt != null ? (
          <ValueRow
            label="Last applied"
            value={<RelativeTime ts={appliedAt * 1000} />}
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
      </div>
    </details>
  );
}

const sentenceCase = (text: string) =>
  text.charAt(0).toUpperCase() + text.slice(1);
