import { Input } from '@ui-sdk/react/input';
import { useState } from 'react';
import { toast } from 'sonner';
import {
  useUpdateUpstream,
  useUpsertOpenAiOrgReportingCredential,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import {
  Button,
  Drawer,
  Field,
  INPUT_SM_CLASS,
  Notice,
} from '../ui/primitives';
import { ConsoleLink } from './connect/parts';

const OPENAI_ADMIN_KEYS_URL =
  'https://platform.openai.com/settings/organization/admin-keys';

/** Saves the admin key and scope behind OpenAI's own usage figures. */
export function OpenAiReportingDrawer({
  open,
  onOpenChange,
  initialOrgId,
  initialProjectId,
  upstreamId,
  upstreamSpecRevision,
  canBindScope,
  isWif,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initialOrgId: string | null;
  initialProjectId: string | null;
  upstreamId?: string;
  upstreamSpecRevision?: number;
  canBindScope: boolean;
  isWif: boolean;
}) {
  const upsertOpenaiOrgKey = useUpsertOpenAiOrgReportingCredential();
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const [orgInput, setOrgInput] = useState(initialOrgId ?? '');
  const [projectInput, setProjectInput] = useState(initialProjectId ?? '');
  const [orgKeyInput, setOrgKeyInput] = useState('');
  const [orgError, setOrgError] = useState<string | null>(null);
  const guard = useDirtyGuard({
    dirty:
      orgKeyInput !== '' ||
      orgInput !== (initialOrgId ?? '') ||
      projectInput !== (initialProjectId ?? ''),
    onDiscard: () => onOpenChange(false),
  });
  const requestOpen = (next: boolean) => {
    if (next) onOpenChange(true);
    else guard.guardClose(() => onOpenChange(false));
  };
  const busy = upsertOpenaiOrgKey.isPending || updateUpstream.isPending;

  const saveOpenaiOrgReportingKey = async () => {
    const trimmedOrg = orgInput.trim();
    const trimmedProject = projectInput.trim();
    const trimmedKey = orgKeyInput.trim();
    if (!trimmedOrg) {
      setOrgError('Enter the OpenAI organization ID (org-...).');
      return;
    }
    if (
      !trimmedKey &&
      !(
        trimmedOrg !== (initialOrgId ?? '') ||
        trimmedProject !== (initialProjectId ?? '')
      )
    ) {
      setOrgError('Enter an OpenAI organization admin key (sk-admin-...).');
      return;
    }
    setOrgError(null);
    try {
      if (trimmedKey) {
        await upsertOpenaiOrgKey.mutateAsync({
          orgId: trimmedOrg,
          administrator_key: trimmedKey,
        });
      }
      const needsScopeBind =
        canBindScope &&
        (trimmedOrg !== (initialOrgId ?? '') ||
          trimmedProject !== (initialProjectId ?? ''));
      if (needsScopeBind) {
        if (upstreamId && upstreamSpecRevision !== undefined) {
          await updateUpstream.mutateAsync({
            id: upstreamId,
            spec_revision: upstreamSpecRevision,
            body: {
              openai_org_id: trimmedOrg,
              project_id: trimmedProject || null,
            },
          });
          toast.success(
            trimmedKey
              ? `Saved reporting key and bound ${trimmedOrg} to this upstream`
              : `Updated reporting scope for ${trimmedOrg}`,
          );
        } else if (trimmedKey) {
          toast.warning(
            `Saved reporting key for ${trimmedOrg}, but this upstream's reporting scope is not bound yet.`,
          );
        }
      } else if (trimmedKey) {
        toast.success(`Saved reporting key for ${trimmedOrg}`);
      } else {
        setOrgError(
          'Enter an OpenAI organization admin key (sk-admin-...) to save.',
        );
        return;
      }
      setOrgKeyInput('');
      guard.release();
      onOpenChange(false);
    } catch (err) {
      setOrgError(
        err instanceof Error
          ? err.message
          : 'Could not save OpenAI reporting key.',
      );
    }
  };

  return (
    <Drawer
      open={open}
      onOpenChange={requestOpen}
      title="OpenAI reported usage"
      width="md"
    >
      <div
        className="flex flex-col gap-4 p-4 sm:p-6"
        data-testid="openai-org-key-drawer"
      >
        <Notice tone="info">
          <div className="space-y-1">
            <p>
              One admin key serves the whole organization: every upstream of it
              on this server reads its usage with this key.
            </p>
            {isWif ? (
              <p>
                OpenAI’s Usage and Costs API requires a static{' '}
                <code className="font-mono text-data">sk-admin-…</code> key;
                workload identity covers inference only.
              </p>
            ) : null}
            <ConsoleLink href={OPENAI_ADMIN_KEYS_URL}>
              OpenAI Admin keys
            </ConsoleLink>
          </div>
        </Notice>
        {orgError ? (
          <Notice tone="danger" role="alert">
            {orgError}
          </Notice>
        ) : null}
        <Field
          required
          label="OpenAI organization ID"
          hint={
            !canBindScope
              ? 'Your role cannot change which organization this upstream reports on.'
              : undefined
          }
        >
          <Input
            aria-label="OpenAI organization ID"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="org-..."
            spellCheck={false}
            value={orgInput}
            disabled={busy || !canBindScope}
            onChange={(e) => setOrgInput(e.target.value)}
          />
        </Field>
        <Field
          label="Project ID (optional)"
          hint={
            !canBindScope
              ? 'Your role cannot change which organization this upstream reports on.'
              : 'Restrict reported usage and costs to a single OpenAI project.'
          }
        >
          <Input
            aria-label="OpenAI project ID"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="proj_..."
            spellCheck={false}
            value={projectInput}
            disabled={busy || !canBindScope}
            onChange={(e) => setProjectInput(e.target.value)}
          />
        </Field>
        <Field
          label="Admin API key"
          hint={
            initialOrgId
              ? 'Leave blank to update only this upstream’s org/project scope.'
              : undefined
          }
        >
          <Input
            aria-label="OpenAI admin API key"
            type="password"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="sk-admin-..."
            autoComplete="off"
            value={orgKeyInput}
            disabled={busy}
            onChange={(e) => setOrgKeyInput(e.target.value)}
          />
        </Field>
        <div className="flex justify-end gap-2 pt-2">
          <Button disabled={busy} onClick={() => requestOpen(false)}>
            Cancel
          </Button>
          <Button
            variant="primary"
            loading={busy}
            data-testid="openai-org-key-drawer-save"
            onClick={() => void saveOpenaiOrgReportingKey()}
          >
            Save reporting key
          </Button>
        </div>
      </div>
      <DirtyGuardDialog guard={guard} subject="OpenAI reported usage" />
    </Drawer>
  );
}
