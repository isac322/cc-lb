import { Input } from '@ui-sdk/react/input';
import { ArrowUpRight, TriangleAlert } from 'lucide-react';
import { useId, useRef, useState } from 'react';
import { resolveDefaultProxyOrigin } from '../../../lib/proxyOrigin';
import { useIssueKey, useStatus } from '../../../lib/queries';
import {
  CONNECT_CLIENTS,
  connectClient,
  isConnectClientId,
} from '../../connect/clients';
import {
  buildConnectAgentPrompt,
  buildConnectPlan,
  type ConnectClientId,
  type ConnectGeneratorInput,
} from '../../connect/connectGenerators';
import { CodeBlock, CopyField } from '../../kit/CopyField';
import { useDirtyGuard } from '../../kit/DirtyGuard';
import {
  Button,
  ConfirmDialog,
  cx,
  Field,
  INPUT_CLASS,
  Modal,
  Notice,
  SECTION_LINK_CLASS,
  SegmentedControl,
} from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { saveErrorText } from './accessMutations';

type Target = 'this' | 'other';

function saveCommand(key: string): string {
  return `umask 077 && mkdir -p "$HOME/.config/cc-lb" && printf '%s' '${key}' > "$HOME/.config/cc-lb/proxy-key"`;
}

function setupInput(
  client: ConnectClientId,
  target: Target,
  proxyOrigin: string,
  serverVersion: string | undefined,
): ConnectGeneratorInput {
  return {
    authKind: 'static',
    client,
    proxyOrigin,
    adminOrigin: window.location.origin,
    audience: target === 'other' ? 'other' : 'self',
    serverVersion,
    federation: {
      authMode: 'oidc',
      profileName: '',
      configPath: '',
      issuer: null,
      rule: null,
      cfAppUrl: '',
      oidcClientId: '',
      assertionFilePath: '',
    },
  };
}

/** What to do with the new key: finish here, or give it to someone else. */
function KeyHandoff({
  plaintext,
  name,
  initialTool,
}: {
  plaintext: string;
  name: string;
  initialTool: ConnectClientId;
}) {
  const status = useStatus();
  const [target, setTarget] = useState<Target>('this');
  const [client, setClient] = useState<ConnectClientId>(initialTool);
  const toolLabelId = useId();
  const tool = connectClient(client).label;
  const input = setupInput(
    client,
    target,
    resolveDefaultProxyOrigin(status.data?.public_proxy_url),
    status.data?.version,
  );
  const prompt = buildConnectAgentPrompt(input);
  // What the setup takes away is said before the text that does it.
  const replaces = buildConnectPlan(input).flatMap(
    (step) => step.replaces ?? [],
  );
  const warning =
    replaces.length > 0 ? (
      <p className="flex items-start gap-2 text-body text-text">
        <TriangleAlert
          aria-hidden="true"
          strokeWidth={1.75}
          className="mt-0.5 size-4 shrink-0 text-warn-text"
        />
        <span className="min-w-0 wrap-anywhere">{replaces.join(' ')}</span>
      </p>
    ) : null;

  return (
    <div className="flex flex-col gap-6">
      <div data-agent-secret>
        <CopyField label="Proxy key" value={plaintext} />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
        <SegmentedControl<Target>
          ariaLabel="Where the key will be used"
          value={target}
          onChange={setTarget}
          options={[
            { value: 'this', label: 'This machine' },
            { value: 'other', label: 'Hand over' },
          ]}
        />
        <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">
          <span id={toolLabelId} className="text-body text-text-muted">
            Tool
          </span>
          <div className="w-40 min-w-0 max-w-full">
            <Select
              aria-labelledby={toolLabelId}
              value={client}
              onChange={(next) => {
                if (isConnectClientId(next)) setClient(next);
              }}
              options={CONNECT_CLIENTS.map(({ id, label }) => ({
                value: id,
                label,
              }))}
            />
          </div>
        </div>
      </div>
      {target === 'this' ? (
        <ol className="flex flex-col gap-6">
          <li className="flex flex-col gap-2">
            <p className="text-body text-text">
              1. Run this in a terminal. It saves the key in a file only you can
              read.
            </p>
            <div data-agent-secret>
              <CodeBlock
                label="Save the key"
                code={saveCommand(plaintext)}
                wrap
              />
            </div>
          </li>
          <li className="flex flex-col gap-2">
            <p className="text-body text-text">
              {client === 'sdk'
                ? '2. Give this to a coding agent in your project. It uses the saved key.'
                : `2. Paste this into ${tool}. It sets itself up with the saved key.`}
            </p>
            {warning}
            <CodeBlock
              label={`Setup for ${tool}`}
              code={prompt}
              maxLines={6}
              wrap
            />
          </li>
        </ol>
      ) : (
        <ol className="flex flex-col gap-6">
          <li className="text-body text-text">
            1. Send the key above to {name} through a private channel, such as a
            password manager.
          </li>
          <li className="flex flex-col gap-2">
            <p className="text-body text-text">
              2. Send this setup text any way you like. It contains no secret
              and explains how to save the key.
            </p>
            {warning}
            <CodeBlock
              label={`Setup text for ${tool}`}
              code={prompt}
              maxLines={6}
              wrap
            />
          </li>
        </ol>
      )}
      <a
        href={`/connect?auth=static&tool=${client}`}
        target="_blank"
        rel="noreferrer"
        className={cx(SECTION_LINK_CLASS, 'self-start')}
      >
        More options in Connect
        <ArrowUpRight
          aria-hidden="true"
          className="size-4"
          strokeWidth={1.75}
        />
        <span className="sr-only">(opens in a new tab)</span>
      </a>
    </div>
  );
}

/**
 * Issues one proxy key and shows it once. After that it refuses every way out
 * except Done, because the key cannot be read again.
 */
export function IssueKeyDialog({
  open,
  principal,
  onClose,
  onIssued,
  initialTool = 'claude',
}: {
  open: boolean;
  principal: { id: string; name: string };
  onClose: () => void;
  onIssued?: (key: { key_id: string }) => void;
  initialTool?: ConnectClientId;
}) {
  const issue = useIssueKey();
  // The mutation publishes `isPending` a render late; a second click in the
  // same burst would mint a key nobody ever sees.
  const inFlight = useRef(false);
  const [label, setLabel] = useState('');
  const [plaintext, setPlaintext] = useState<string | null>(null);
  const close = () => {
    setLabel('');
    setPlaintext(null);
    issue.reset();
    onClose();
  };
  const guard = useDirtyGuard({
    dirty: plaintext !== null || issue.isPending,
    onDiscard: close,
    searchKeys: ['selectedId', 'view'],
  });
  const submit = () => {
    if (inFlight.current) return;
    inFlight.current = true;
    issue.mutate(
      { id: principal.id, label: label.trim() },
      {
        onSuccess: (key) => {
          setPlaintext(key.plaintext_key);
          onIssued?.(key);
        },
        onSettled: () => {
          inFlight.current = false;
        },
      },
    );
  };

  return (
    <>
      <Modal
        open={open || plaintext !== null}
        onOpenChange={(next) => {
          if (!next) close();
        }}
        preventDismiss={issue.isPending || plaintext !== null}
        size={plaintext === null ? 'md' : 'lg'}
        title={
          plaintext === null
            ? `Issue a key for ${principal.name}`
            : `New key for ${principal.name}`
        }
        description={
          plaintext === null
            ? undefined
            : 'Copy it now. cc-lb cannot show it again, so this stays open until you choose Done.'
        }
        footer={
          plaintext === null ? (
            <>
              <Button
                variant="ghost"
                disabled={issue.isPending}
                onClick={close}
              >
                Cancel
              </Button>
              <Button
                variant="primary"
                loading={issue.isPending}
                onClick={submit}
              >
                {issue.isPending ? 'Issuing...' : 'Issue key'}
              </Button>
            </>
          ) : (
            <Button variant="primary" onClick={close}>
              Done
            </Button>
          )
        }
      >
        {plaintext === null ? (
          <form
            className="flex flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault();
              submit();
            }}
          >
            <Field
              label="Label"
              hint="Where the key will live, so you can tell keys apart later. Optional."
            >
              <Input
                className={INPUT_CLASS}
                value={label}
                placeholder="laptop, ci, prod-app"
                disabled={issue.isPending}
                onChange={(event) => setLabel(event.target.value)}
              />
            </Field>
            {issue.error ? (
              <Notice tone="danger" title="No key was issued">
                {saveErrorText(issue.error)}
              </Notice>
            ) : null}
          </form>
        ) : (
          <KeyHandoff
            plaintext={plaintext}
            name={principal.name}
            initialTool={initialTool}
          />
        )}
      </Modal>
      <ConfirmDialog
        open={guard.asking}
        onOpenChange={(next) => {
          if (!next) guard.keepEditing();
        }}
        title="Leave without the key?"
        description="The new key is still on screen and cannot be shown again. If you leave before saving it, revoke it and issue another."
        cancelLabel="Stay"
        confirmLabel="Leave"
        destructive
        closeOnConfirm={false}
        onConfirm={guard.discard}
      />
    </>
  );
}
