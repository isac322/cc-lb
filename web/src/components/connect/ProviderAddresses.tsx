import { Check, ChevronDown, Copy } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import type { ProviderFamily } from '../../lib/providers';
import { useCopyButton } from '../../lib/useCopyButton';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, cx, IconButton, Section, Skeleton } from '../ui/primitives';
import { connectClient } from './clients';
import {
  buildProviderEndpointRows,
  type ConnectClientId,
  type ProviderEndpointRow,
} from './connectGenerators';

const LOGOS: Record<ProviderEndpointRow['provider'], ProviderFamily> = {
  Anthropic: 'anthropic',
  OpenAI: 'openai',
  Gemini: 'gemini',
  xAI: 'xai',
};

function AddressRow({
  row,
  usedBy,
  notesId,
  showNotes,
}: {
  row: ProviderEndpointRow;
  /** The chosen tool, when this is the one address it uses. */
  usedBy: string | null;
  notesId: string;
  showNotes: boolean;
}) {
  const { copied, copy } = useCopyButton();
  const name = row.purpose ? `${row.provider} ${row.purpose}` : row.provider;
  return (
    <li className="border-b border-subtle py-1.5">
      <div className="grid min-h-9 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 @xl:grid-cols-[13rem_minmax(0,1fr)_auto]">
        <div className="flex min-w-0 items-center gap-2.5 text-body">
          <span aria-hidden="true" className="inline-flex text-text-muted">
            <ProviderLogo provider={LOGOS[row.provider]} title="" />
          </span>
          <span className="min-w-0">
            <span className="font-medium text-text">{row.provider}</span>
            {row.purpose ? (
              <span className="text-text-muted"> {row.purpose}</span>
            ) : null}
          </span>
        </div>
        <div className="col-start-1 flex min-w-0 flex-wrap items-baseline gap-x-3 @xl:col-start-2 @xl:row-start-1">
          <code className="min-w-0 font-mono text-[0.78125rem] leading-5 text-text [overflow-wrap:anywhere]">
            {row.baseUrl}
          </code>
          {usedBy ? (
            <span className="whitespace-nowrap text-caption text-text-faint">
              Used by {usedBy}
            </span>
          ) : null}
        </div>
        <IconButton
          className="-mr-2 col-start-2 row-span-2 row-start-1 @xl:col-start-3 @xl:row-span-1"
          label={`Copy ${name} address`}
          onClick={() => void copy(row.baseUrl, `${name} address`)}
        >
          {copied ? (
            <Check aria-hidden="true" strokeWidth={1.75} />
          ) : (
            <Copy aria-hidden="true" strokeWidth={1.75} />
          )}
        </IconButton>
      </div>
      {showNotes ? (
        <dl
          id={notesId}
          className="grid grid-cols-1 gap-x-4 pt-1 pb-2 text-body-sm text-text-muted @xl:grid-cols-[12rem_minmax(0,1fr)] @xl:pl-[14rem]"
        >
          <dt className="text-text-faint @xl:hidden">Sign-in headers</dt>
          <dd className="font-mono text-[0.75rem] leading-[1.125rem] [overflow-wrap:anywhere] @xl:col-span-2">
            {row.authHeaders}
          </dd>
          <dt className="mt-1 text-text-faint @xl:hidden">Requests</dt>
          <dd className="@xl:col-span-2">{row.notes}</dd>
        </dl>
      ) : null}
    </li>
  );
}

/** The address of every provider behind the proxy, for tools set up elsewhere. */
export function ProviderAddresses({
  origin,
  client,
  loading,
}: {
  origin: string;
  client: ConnectClientId;
  loading: boolean;
}) {
  const [showNotes, setShowNotes] = useState(false);
  const notesId = useId();
  const rows = useMemo(() => buildProviderEndpointRows(origin), [origin]);
  const { endpoint, label } = connectClient(client);
  return (
    <Section
      title="Provider addresses"
      subtitle="For a tool that is not listed above"
      action={
        // The wrapper carries the outdent, so the label keeps its full width.
        <div className="sm:-mr-3 max-sm:-ml-3">
          <Button
            variant="ghost"
            aria-expanded={showNotes}
            aria-controls={
              showNotes
                ? rows.map((row) => `${notesId}-${row.id}`).join(' ')
                : undefined
            }
            onClick={() => setShowNotes((value) => !value)}
            iconRight={
              <ChevronDown
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'transition-transform motion-reduce:transition-none',
                  showNotes && 'rotate-180',
                )}
              />
            }
          >
            Technical notes
          </Button>
        </div>
      }
    >
      <ul
        aria-busy={loading || undefined}
        className="@container border-t border-subtle"
      >
        {rows.map((row) =>
          loading ? (
            <li
              key={row.id}
              className="flex min-h-12 items-center gap-4 border-b border-subtle"
            >
              <Skeleton className="h-4 w-24" />
              <Skeleton className="h-4 w-72 max-w-[50%]" />
            </li>
          ) : (
            <AddressRow
              key={row.id}
              row={row}
              usedBy={row.id === endpoint ? label : null}
              notesId={`${notesId}-${row.id}`}
              showNotes={showNotes}
            />
          ),
        )}
      </ul>
      {showNotes ? (
        <p className="max-w-[70ch] text-body-sm text-text-muted">
          Always keep the provider part of the path. Requests to a bare{' '}
          <code className="font-mono text-[0.75rem]">/v1/models</code>, or to
          xAI without its prefix, return 404{' '}
          <code className="font-mono text-[0.75rem]">
            operation_not_supported
          </code>
          .
        </p>
      ) : null}
    </Section>
  );
}
