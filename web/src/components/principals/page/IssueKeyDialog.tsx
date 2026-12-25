import { Input } from '@ui-sdk/react/input';
import { ArrowUpRight } from 'lucide-react';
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
  type ConnectClientId,
  type ConnectGeneratorInput,
} from '../../connect/connectGenerators';
import { CodeBlock, CopyField } from '../../kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from '../../kit/DirtyGuard';
import { useOverlayHistory } from '../../kit/useOverlayHistory';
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
  proxyOrigin: string,
): ConnectGeneratorInput {
  return {
    authKind: 'static',
    client,
    proxyOrigin,
    adminOrigin: window.location.origin,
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
function KeyHandoff({ plaintext, name }: { plaintext: string; name: string }) {
  const status = useStatus();
  const [target, setTarget] = useState<Target>('this');
  const [client, setClient] = useState<ConnectClientId>('claude');
  const toolLabelId = useId();
  const tool = connectClient(client).label;
  const input = setupInput(
    client,
    resolveDefaultProxyOrigin(status.data?.public_proxy_url),
  );
  const prompt = buildConnectAgentPrompt(input);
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
            <p className="text-body text-text">1. Run this in a terminal</p>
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
                ? '2. Give this to a coding agent in your project'
                : `2. Paste this into ${tool}`}
            </p>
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
              2. Send this setup text. It contains no secret.
            </p>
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
 * Issues one proxy key and shows it once. After that every way out except Done
 * asks first, because the key cannot be read again.
 */
export function IssueKeyDialog({
  open,
  principal,
  onClose,
  onIssued,
}: {
  open: boolean;
  principal: { id: string; name: string; enabled: boolean };
  onClose: () => void;
  onIssued?: (key: { key_id: string }) => void;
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
  // A key exists, or is about to: leaving would lose it.
  const minted = plaintext !== null || issue.isPending;
  const guard = useDirtyGuard({
    dirty: minted || (open && label.trim() !== ''),
    onDiscard: close,
    searchKeys: ['selectedId', 'view'],
  });
  useOverlayHistory(open || plaintext !== null, () => {
    if (!issue.isPending) guard.guardClose(close);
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
          if (!next) guard.guardClose(close);
        }}
        preventDismiss={issue.isPending}
        size={plaintext === null ? 'md' : 'lg'}
        title={
          plaintext === null
            ? `Issue a key for ${principal.name}`
            : `New key for ${principal.name}`
        }
        description={
          plaintext === null
            ? principal.enabled
              ? undefined
              : `${principal.name} is off`
            : 'Copy it now. It is not shown again.'
        }
        footer={
          plaintext === null ? (
            <>
              <Button disabled={issue.isPending} onClick={close}>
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
            <Field label="Label (optional)">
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
          <KeyHandoff plaintext={plaintext} name={principal.name} />
        )}
      </Modal>
      {minted ? (
        <ConfirmDialog
          open={guard.asking}
          onOpenChange={(next) => {
            if (!next) guard.keepEditing();
          }}
          title="Leave without the key?"
          description="It is not shown again. If you did not save it, revoke it."
          cancelLabel="Stay"
          confirmLabel="Leave"
          destructive
          closeOnConfirm={false}
          onConfirm={guard.discard}
        />
      ) : (
        <DirtyGuardDialog guard={guard} />
      )}
    </>
  );
}
