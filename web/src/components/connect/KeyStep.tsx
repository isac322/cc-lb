import { Check, Copy } from 'lucide-react';
import { useState } from 'react';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useCopyButton } from '../../lib/useCopyButton';
import { IssueKeyDialog } from '../principals/page/IssueKeyDialog';
import { Button, SegmentedControl } from '../ui/primitives';
import { Select } from '../ui/Select';
import { connectClient } from './clients';
import { SAVE_PROXY_KEY_COMMAND } from './connectGenerators';
import type { ConnectSetup } from './useConnectSetup';

/** A message to the person who can do what the reader may not. */
export function CopyRequest({ text }: { text: string }) {
  const { copied, copy } = useCopyButton();
  return (
    <Button
      iconLeft={
        copied ? (
          <Check aria-hidden="true" strokeWidth={1.75} />
        ) : (
          <Copy aria-hidden="true" strokeWidth={1.75} />
        )
      }
      onClick={() => void copy(text, 'Request')}
    >
      {copied ? 'Copied' : 'Copy the request'}
    </Button>
  );
}

function CopySaveCommand() {
  const { copied, copy } = useCopyButton();
  return (
    <Button
      iconLeft={
        copied ? (
          <Check aria-hidden="true" strokeWidth={1.75} />
        ) : (
          <Copy aria-hidden="true" strokeWidth={1.75} />
        )
      }
      onClick={() => void copy(SAVE_PROXY_KEY_COMMAND, 'Save command')}
    >
      {copied ? 'Copied' : 'Copy save command'}
    </Button>
  );
}

/** With a proxy key: have one saved, or get one, before copying the setup. */
export function KeyStep({ setup }: { setup: ConnectSetup }) {
  const canIssue = useOrdinaryPermission()('principal_keys:issue');
  const [source, setSource] = useState<'have' | 'issue'>('have');
  const [principalId, setPrincipalId] = useState('');
  const [dialogOpen, setDialogOpen] = useState(false);
  const other = setup.audience === 'other';
  const tool = connectClient(setup.client).label;
  const principals = setup.principals.filter((p) => p.enabled !== false);
  const principal = principals.find((p) => p.id === principalId) ?? null;

  return (
    <div className="flex flex-col items-start gap-3">
      <SegmentedControl
        ariaLabel="Proxy key"
        value={source}
        onChange={setSource}
        options={[
          { value: 'have', label: other ? 'They have a key' : 'I have a key' },
          { value: 'issue', label: 'Issue a key' },
        ]}
      />
      {source === 'have' ? (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <p className="max-w-[65ch] min-w-0 text-body text-text-muted">
            The setup reads it from{' '}
            <code className="font-mono text-[0.78125rem] text-text [overflow-wrap:anywhere]">
              ~/.config/cc-lb/proxy-key
            </code>
            . Not saved there yet? Run the save command in a terminal and paste
            the key when it asks.
          </p>
          <CopySaveCommand />
        </div>
      ) : canIssue && principals.length > 0 ? (
        <div className="flex w-full flex-wrap items-center gap-2">
          <Select
            aria-label="Principal for the new key"
            className="w-full sm:w-64"
            value={principal?.id ?? ''}
            placeholder="Choose a principal"
            options={principals.map((p) => ({ value: p.id, label: p.name }))}
            onChange={setPrincipalId}
          />
          <Button
            aria-disabled={principal === null || undefined}
            className={principal === null ? 'control-disabled' : undefined}
            onClick={() => {
              if (principal) setDialogOpen(true);
            }}
          >
            Issue key
          </Button>
          <p className="w-full text-body-sm text-text-faint">
            {principal
              ? `The key belongs to ${principal.name}. You see it once, then save it on ${other ? 'their' : 'this'} machine.`
              : 'Choose the principal the key belongs to first.'}
          </p>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <p className="max-w-[65ch] text-body text-text-muted">
            {canIssue
              ? 'You cannot see the list of principals. Ask your cc-lb admin for a key.'
              : 'Your role cannot issue keys. Ask your cc-lb admin for one.'}
          </p>
          <CopyRequest
            text={`Could you issue a cc-lb proxy key for me? I am setting up ${tool} at ${setup.shownOrigin}.`}
          />
        </div>
      )}
      {principal ? (
        <IssueKeyDialog
          open={dialogOpen}
          principal={{ id: principal.id, name: principal.name }}
          initialTool={setup.client}
          onClose={() => setDialogOpen(false)}
        />
      ) : null}
    </div>
  );
}
