import { Input } from '@ui-sdk/react/input';
import { useId, useState } from 'react';
import { toast } from 'sonner';
import { failureText } from '../../lib/errors';
import {
  useUpdateUpstream,
  useUpsertOpenAiOrgReportingCredential,
} from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { useOverlayHistory } from '../kit/useOverlayHistory';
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
  const [errors, setErrors] = useState<{
    org?: string;
    project?: string;
    key?: string;
  }>({});
  const [failure, setFailure] = useState<string | null>(null);
  const formId = useId();
  const guard = useDirtyGuard({
    dirty:
      orgKeyInput !== '' ||
      orgInput !== (initialOrgId ?? '') ||
      projectInput !== (initialProjectId ?? ''),
    onDiscard: () => onOpenChange(false),
  });
  const busy = upsertOpenaiOrgKey.isPending || updateUpstream.isPending;
  const requestClose = () => {
    if (!busy) guard.guardClose(() => onOpenChange(false));
  };
  useOverlayHistory(open, requestClose);

  const saveOpenaiOrgReportingKey = async () => {
    if (busy) return;
    const trimmedOrg = orgInput.trim();
    const trimmedProject = projectInput.trim();
    const trimmedKey = orgKeyInput.trim();
    const projectChanged = trimmedProject !== (initialProjectId ?? '');
    const scopeChanged =
      canBindScope && (trimmedOrg !== (initialOrgId ?? '') || projectChanged);
    const next = {
      ...(trimmedOrg ? {} : { org: 'Enter the organization ID (org-...).' }),
      // The server clears the project of a workload identity only.
      ...(!isWif && canBindScope && projectChanged && !trimmedProject
        ? {
            project:
              'The project of an API key cannot be removed. Enter a project ID.',
          }
        : {}),
      ...(trimmedKey || scopeChanged
        ? {}
        : { key: 'Enter an organization admin key (sk-admin-...).' }),
    };
    setErrors(next);
    setFailure(null);
    const invalid =
      'org' in next && canBindScope ? 'org' : Object.keys(next)[0];
    if (invalid) {
      document.getElementById(`${formId}-${invalid}`)?.focus();
      return;
    }
    try {
      if (trimmedKey) {
        await upsertOpenaiOrgKey.mutateAsync({
          orgId: trimmedOrg,
          administrator_key: trimmedKey,
        });
      }
      if (scopeChanged) {
        if (upstreamId && upstreamSpecRevision !== undefined) {
          await updateUpstream.mutateAsync({
            id: upstreamId,
            spec_revision: upstreamSpecRevision,
            body: {
              openai_org_id: trimmedOrg,
              ...(projectChanged
                ? trimmedProject
                  ? { project_id: trimmedProject }
                  : { clear_project_id: true }
                : {}),
            },
          });
          toast.success(
            trimmedKey
              ? `Reporting key for ${trimmedOrg} saved`
              : `Reporting scope for ${trimmedOrg} saved`,
          );
        } else if (trimmedKey) {
          toast.warning(
            `Reporting key for ${trimmedOrg} saved, but not used by this upstream yet`,
          );
        }
      } else {
        toast.success(`Reporting key for ${trimmedOrg} saved`);
      }
      setOrgKeyInput('');
      guard.release();
      onOpenChange(false);
    } catch (err) {
      setFailure(failureText('The reporting key was not saved', err));
    }
  };

  return (
    <Drawer
      open={open}
      onOpenChange={(next) => {
        if (next) onOpenChange(true);
        else requestClose();
      }}
      title="OpenAI reported usage"
      width="md"
    >
      <form
        noValidate
        className="flex flex-col gap-4 p-4 sm:p-6"
        data-testid="openai-org-key-drawer"
        onSubmit={(event) => {
          event.preventDefault();
          void saveOpenaiOrgReportingKey();
        }}
      >
        <Notice tone="info">
          <div className="space-y-1">
            <p>Used for every upstream of this organization.</p>
            {isWif ? (
              <p>
                Needs a static{' '}
                <code className="font-mono text-data">sk-admin-…</code> key.
              </p>
            ) : null}
            <ConsoleLink href={OPENAI_ADMIN_KEYS_URL}>
              OpenAI Admin keys
            </ConsoleLink>
          </div>
        </Notice>
        <Field
          required
          label="OpenAI organization ID"
          error={errors.org}
          hint={
            !canBindScope
              ? 'Your role cannot change which organization this upstream reports on.'
              : undefined
          }
        >
          <Input
            id={`${formId}-org`}
            aria-label="OpenAI organization ID"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="org-..."
            spellCheck={false}
            value={orgInput}
            disabled={!canBindScope}
            readOnly={busy}
            onChange={(e) => {
              setOrgInput(e.target.value);
              setErrors({});
            }}
          />
        </Field>
        <Field
          label="Project ID (optional)"
          error={errors.project}
          hint={
            !canBindScope
              ? 'Your role cannot change which organization this upstream reports on.'
              : 'Limits usage and costs to one project.'
          }
        >
          <Input
            id={`${formId}-project`}
            aria-label="OpenAI project ID"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="proj_..."
            spellCheck={false}
            value={projectInput}
            disabled={!canBindScope}
            readOnly={busy}
            onChange={(e) => {
              setProjectInput(e.target.value);
              setErrors({});
            }}
          />
        </Field>
        <Field
          label="Admin API key"
          error={errors.key}
          hint={
            initialOrgId
              ? 'Leave blank to update only this upstream’s org/project scope.'
              : undefined
          }
        >
          <Input
            id={`${formId}-key`}
            aria-label="OpenAI admin API key"
            type="password"
            className={`${INPUT_SM_CLASS} font-mono`}
            placeholder="sk-admin-..."
            autoComplete="off"
            value={orgKeyInput}
            readOnly={busy}
            onChange={(e) => {
              setOrgKeyInput(e.target.value);
              setErrors({});
            }}
          />
        </Field>
        {failure ? (
          <Notice tone="danger" role="alert">
            {failure}
          </Notice>
        ) : null}
        <div className="flex justify-end gap-2 pt-2">
          <Button disabled={busy} onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            type="submit"
            variant="primary"
            loading={busy}
            data-testid="openai-org-key-drawer-save"
          >
            Save reporting key
          </Button>
        </div>
      </form>
      <DirtyGuardDialog guard={guard} subject="OpenAI reported usage" />
    </Drawer>
  );
}
