import { Link } from '@tanstack/react-router';
import { useMemo } from 'react';
import { logsLink } from '../../lib/links';
import { CodeBlock } from '../kit/CopyField';
import { SECTION_LINK_CLASS } from '../ui/primitives';
import { connectClient } from './clients';
import {
  buildConnectVerifyCommand,
  type ConnectGeneratorInput,
} from './connectGenerators';

/** Did it work: a call that costs nothing, then the first real request in Logs. */
export function ConnectionCheck({ input }: { input: ConnectGeneratorInput }) {
  const command = useMemo(() => buildConnectVerifyCommand(input), [input]);
  const client = connectClient(input.client);
  const filtered =
    client.harness !== undefined || client.provider !== undefined;
  return (
    <div className="flex flex-col gap-3">
      <CodeBlock label="Connection check" code={command} wrap />
      <Link
        {...logsLink({
          harness: client.harness,
          provider: client.provider,
          range: '1h',
        })}
        className={`${SECTION_LINK_CLASS} self-start`}
      >
        {filtered
          ? `Open ${client.harness ? client.label : 'Gemini'} requests in Logs`
          : 'Open Logs'}
      </Link>
    </div>
  );
}
