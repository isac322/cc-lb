import { Link } from '@tanstack/react-router';
import { useMemo } from 'react';
import { logsLink } from '../../lib/links';
import { CodeBlock } from '../kit/CopyField';
import { SECTION_LINK_CLASS, Section } from '../ui/primitives';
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
    <Section title="Check the connection">
      <p className="max-w-[70ch] text-body text-text-muted">
        The setup runs this check at the end. Run it again at any time on the
        machine you set up: it prints OK and uses no tokens.
      </p>
      <CodeBlock label="Connection check" code={command} wrap />
      <p className="text-body text-text-muted">
        Then send a first message from{' '}
        {client.id === 'sdk' ? 'your code' : client.label}. It shows up in Logs
        within seconds.
      </p>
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
    </Section>
  );
}
