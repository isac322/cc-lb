import { useId } from 'react';
import type { ProviderFamily } from '../../lib/providers';
import { HelpIcon } from '../ui/HelpIcon';
import { ProviderLogo } from '../ui/ProviderLogo';
import {
  buildProviderEndpointRows,
  type ProviderEndpointRow,
} from './connectGenerators';

const LOGOS: Record<ProviderEndpointRow['provider'], ProviderFamily> = {
  Anthropic: 'anthropic',
  OpenAI: 'openai',
  Gemini: 'gemini',
  xAI: 'xai',
  Muse: 'muse',
};

/** Every provider's address behind the proxy, for tools set up elsewhere. */
export function ProviderEndpoints({ origin }: { origin: string }) {
  const titleId = useId();
  return (
    <section aria-labelledby={titleId} className="@container min-w-0">
      <div className="mb-2 flex items-center gap-1.5">
        <h2 id={titleId} className="text-title-card text-text">
          Provider endpoints &amp; headers
        </h2>
        <HelpIcon
          label="Provider path prefix rule"
          text="Always include the provider path prefix. Without it, /v1/responses goes to OpenAI and /v1/messages goes to Anthropic, even for an xAI or Muse model. Unprefixed /v1/models returns 404 operation_not_supported."
        />
      </div>
      <ul className="border-t border-subtle">
        {buildProviderEndpointRows(origin).map((row) => (
          <li
            key={row.provider}
            className="grid grid-cols-1 gap-x-4 gap-y-1 border-b border-subtle py-2.5 @xl:grid-cols-[7rem_minmax(0,1fr)]"
          >
            <div className="flex items-center gap-2 self-start text-body font-medium text-text">
              <span aria-hidden="true" className="inline-flex text-text-muted">
                <ProviderLogo provider={LOGOS[row.provider]} title="" />
              </span>
              {row.provider}
            </div>
            <div className="flex min-w-0 flex-col gap-0.5 [overflow-wrap:anywhere]">
              <code className="font-mono text-[0.78125rem] leading-5 text-text">
                {row.baseUrl}
              </code>
              <code className="font-mono text-data text-text-muted">
                {row.authHeaders}
              </code>
              <span className="text-body-sm text-text-muted">{row.notes}</span>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
