import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ChevronDown, Plus } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  useDeleteOpenAiOrgReportingCredential,
  useOpenAiOrgReportingCredentials,
  useUpsertOpenAiOrgReportingCredential,
  useUpstreamCatalog,
  useUpstreams,
} from '../../lib/queries';
import { CodeBlock } from '../kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { ImpactDialog } from '../kit/ImpactDialog';
import { OverflowMenu } from '../kit/OverflowMenu';
import { PermissionState } from '../ui/PermissionState';
import {
  Button,
  buttonClassName,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  Skeleton,
} from '../ui/primitives';
import { PlaceGroup, PlaceHeading } from './PlaceHeading';
import { INLINE_LINK_CLASS } from './SettingRowView';

const EXAMPLE = `[upstream_wif]
enabled = true
allow_k8s_token_request = true

[[upstream_wif.identities]]
id = "k8s-prod"
kind = "k8s_token_request"
namespace = "llm-proxy"
service_account = "cc-lb"`;

const PROVIDER_NAMES: Record<string, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Gemini',
  vertex: 'Vertex AI',
};

function LoadingRows() {
  return (
    <div aria-busy="true" className="border-t border-subtle">
      {['w-40', 'w-56'].map((width) => (
        <div
          key={width}
          className="flex min-h-12 items-center border-b border-subtle"
        >
          <Skeleton className={cx('h-4', width)} />
        </div>
      ))}
    </div>
  );
}

function WorkloadIdentities() {
  const canCreate = useOrdinaryPermission()('upstreams:create');
  const catalog = useUpstreamCatalog(true);
  const upstreams = useUpstreams();
  const [exampleOpen, setExampleOpen] = useState(false);
  const runtime = catalog.data?.wif_runtime;
  const identities = runtime?.identities ?? [];
  const boundCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const upstream of upstreams.data?.upstreams ?? []) {
      const id = upstream.wif_config?.identity_id;
      if (id) counts.set(id, (counts.get(id) ?? 0) + 1);
    }
    return counts;
  }, [upstreams.data]);
  const body = () => {
    if (isPermissionDenied(catalog.error))
      return <PermissionState headingLevel={4} />;
    if (!catalog.data && catalog.isError)
      return (
        <Notice
          tone="danger"
          title="The workload identities could not be loaded"
          action={
            <Button
              loading={catalog.isFetching}
              onClick={() => void catalog.refetch()}
            >
              Retry
            </Button>
          }
        />
      );
    if (!catalog.data) return <LoadingRows />;
    if (!runtime?.enabled || identities.length === 0)
      return (
        <div className="flex flex-col gap-3">
          <p className="max-w-[75ch] text-body text-text-muted">
            {runtime?.enabled
              ? 'None configured. Add an identity to cc-lb.toml or the Helm values and restart cc-lb.'
              : 'Turned off in this deployment. Turn it on in cc-lb.toml or the Helm values and restart cc-lb.'}
          </p>
          <div className="flex flex-col items-start gap-2">
            <Button
              variant="ghost"
              className="-ml-3"
              aria-expanded={exampleOpen}
              iconRight={
                <ChevronDown
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className={cx(
                    'transition-transform motion-reduce:transition-none',
                    exampleOpen && 'rotate-180',
                  )}
                />
              }
              onClick={() => setExampleOpen((open) => !open)}
            >
              Example configuration
            </Button>
            {exampleOpen ? (
              <CodeBlock
                className="w-full"
                label="Example for Kubernetes"
                code={EXAMPLE}
              />
            ) : null}
          </div>
        </div>
      );
    return (
      <ul className="border-t border-subtle @container">
        {identities.map((identity) => {
          const providers = identity.compatible_providers.length
            ? identity.compatible_providers
            : (identity.allowed_providers ?? []);
          const mapped = [
            ...new Set(
              providers.map((provider) =>
                provider === 'vertex' ? 'gemini' : provider,
              ),
            ),
          ];
          const count =
            boundCounts.get(identity.id) ?? identity.upstream_count ?? 0;
          const blocked = !canCreate
            ? 'You need permission to add upstreams'
            : identity.available
              ? null
              : 'Not available in this deployment';
          return (
            <li
              key={identity.id}
              className="grid grid-cols-1 gap-x-6 gap-y-2 border-b border-subtle py-3 @xl:grid-cols-[minmax(0,1fr)_auto] @xl:items-start"
            >
              <div className="flex min-w-0 flex-col gap-0.5 [overflow-wrap:anywhere]">
                <div className="flex flex-wrap items-baseline gap-x-3">
                  <span className="text-body font-medium text-text">
                    {identity.label || identity.id}
                  </span>
                  <code className="font-mono text-[0.78125rem] text-text-muted">
                    {identity.id}
                  </code>
                </div>
                <span className="font-mono text-[0.78125rem] leading-5 text-text-muted">
                  {identity.target_summary}
                </span>
                <span className="text-body-sm text-text-muted">
                  {providers.length > 0
                    ? `Works with ${providers.map((provider) => PROVIDER_NAMES[provider] ?? provider).join(', ')}`
                    : 'Works with all compatible providers'}
                  {', '}
                  {count > 0 ? (
                    <Link
                      to="/upstreams"
                      search={{ auth: 'wif', q: identity.id }}
                      className={INLINE_LINK_CLASS}
                    >
                      {`${count} ${count === 1 ? 'upstream' : 'upstreams'}`}
                    </Link>
                  ) : (
                    'no upstreams yet'
                  )}
                </span>
                {identity.available ? null : (
                  <span className="text-body-sm text-warn-text">
                    Unavailable.{' '}
                    {identity.restriction_reason ??
                      'This deployment does not allow it.'}
                  </span>
                )}
                {identity.available && identity.restriction_reason ? (
                  <span className="text-body-sm text-warn-text">
                    {identity.restriction_reason}
                  </span>
                ) : null}
              </div>
              <div className="flex flex-col items-start gap-1 @xl:items-end">
                {blocked ? (
                  <>
                    <Button
                      disabled
                      data-testid={`wif-add-upstream-${identity.id}`}
                    >
                      Add upstream
                    </Button>
                    <span className="text-caption text-text-faint">
                      {blocked}
                    </span>
                  </>
                ) : (
                  <Link
                    to="/upstreams"
                    search={{
                      action: 'new',
                      wifIdentity: identity.id,
                      wifProvider: mapped.length === 1 ? mapped[0] : undefined,
                    }}
                    data-testid={`wif-add-upstream-${identity.id}`}
                    aria-label={`Add upstream with ${identity.id}`}
                    className={buttonClassName('secondary')}
                  >
                    Add upstream
                  </Link>
                )}
              </div>
            </li>
          );
        })}
      </ul>
    );
  };
  return (
    <PlaceGroup
      id="workload-identities"
      title="Workload identities"
      description="Lets upstreams sign in with this deployment’s own identity instead of a stored key. Declared in cc-lb.toml or the Helm values and applied on restart."
    >
      {body()}
    </PlaceGroup>
  );
}

const STATUS_TEXT: Record<string, { text: string; tone: string }> = {
  configured: { text: 'Configured', tone: 'text-text' },
  denied: { text: 'Refused by OpenAI', tone: 'text-danger-text' },
  unavailable: { text: 'OpenAI not reachable', tone: 'text-warn-text' },
};

interface FormState {
  orgId: string;
  label: string;
  key: string;
  /** Set when an existing organization's key is replaced. */
  replaces: string | null;
}

function ReportingKeyForm({
  initial,
  onClose,
}: {
  initial: FormState;
  onClose: () => void;
}) {
  const upsert = useUpsertOpenAiOrgReportingCredential();
  const [form, setForm] = useState(initial);
  const [tried, setTried] = useState(false);
  const formRef = useRef<HTMLFormElement>(null);
  const dirty =
    form.orgId !== initial.orgId ||
    form.label !== initial.label ||
    form.key !== '';
  const guard = useDirtyGuard({ dirty, searchKeys: ['category'] });
  const replaces = form.replaces;
  const errors = {
    orgId: form.orgId.trim() ? undefined : 'Enter the organization ID',
    key: form.key.trim() ? undefined : 'Enter the admin API key',
  };
  // Opening the form moves the keyboard to its first empty field.
  useEffect(() => {
    [...(formRef.current?.querySelectorAll('input') ?? [])]
      .find((input) => input.value === '' && !input.dataset.optional)
      ?.focus();
  }, []);
  const submit = async () => {
    setTried(true);
    if (errors.orgId || errors.key) {
      formRef.current
        ?.querySelector<HTMLInputElement>(
          errors.orgId ? '[name=org]' : '[name=key]',
        )
        ?.focus();
      return;
    }
    const orgId = form.orgId.trim();
    try {
      await upsert.mutateAsync({
        orgId,
        administrator_key: form.key.trim(),
        ...(form.label.trim() ? { label: form.label.trim() } : {}),
      });
      guard.release();
      toast.success(`Reporting key for ${orgId} saved`);
      onClose();
    } catch {
      // Shown in the form from the mutation's own error.
    }
  };
  return (
    <form
      ref={formRef}
      noValidate
      aria-label={
        replaces ? `Replace the key of ${replaces}` : 'Add reporting key'
      }
      className="mb-4 flex flex-col gap-4 surface-raise rounded-md p-4"
      onSubmit={(event) => {
        event.preventDefault();
        void submit();
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !upsert.isPending) {
          event.preventDefault();
          guard.guardClose(onClose);
        }
      }}
    >
      <div className="grid grid-cols-1 gap-4 @xl:grid-cols-2">
        <Field
          label="Organization ID"
          required
          error={tried ? errors.orgId : undefined}
        >
          <Input
            name="org"
            className={INPUT_CLASS}
            placeholder="org-..."
            spellCheck={false}
            autoComplete="off"
            readOnly={replaces !== null}
            value={form.orgId}
            disabled={upsert.isPending}
            onChange={(event) =>
              setForm({ ...form, orgId: event.currentTarget.value })
            }
          />
        </Field>
        <Field label="Label (optional)">
          <Input
            name="label"
            data-optional="true"
            className={INPUT_CLASS}
            autoComplete="off"
            value={form.label}
            disabled={upsert.isPending}
            onChange={(event) =>
              setForm({ ...form, label: event.currentTarget.value })
            }
          />
        </Field>
        <div className="@xl:col-span-2">
          <Field
            label="Admin API key"
            required
            hint="Starts with sk-admin. Stored encrypted and never shown again."
            error={tried ? errors.key : undefined}
          >
            <Input
              name="key"
              type="password"
              className={INPUT_CLASS}
              placeholder="sk-admin-..."
              autoComplete="off"
              value={form.key}
              disabled={upsert.isPending}
              onChange={(event) =>
                setForm({ ...form, key: event.currentTarget.value })
              }
            />
          </Field>
        </div>
      </div>
      {upsert.isError ? (
        <Notice tone="danger" title="The key could not be saved">
          {upsert.error instanceof Error && upsert.error.message
            ? upsert.error.message
            : 'The server gave no reason.'}
        </Notice>
      ) : null}
      <div className="flex flex-wrap justify-end gap-2">
        <Button
          type="button"
          disabled={upsert.isPending}
          onClick={() => guard.guardClose(onClose)}
        >
          Cancel
        </Button>
        <Button
          type="submit"
          variant="primary"
          loading={upsert.isPending}
          data-testid="openai-org-cred-save"
        >
          {replaces ? 'Replace key' : 'Save key'}
        </Button>
      </div>
      <DirtyGuardDialog guard={guard} subject="this reporting key" />
    </form>
  );
}

function ReportingKeys() {
  const can = useOrdinaryPermission();
  const canRead = can('openai_org_credential:read');
  const canUpdate = can('openai_org_credential:update');
  const credentials = useOpenAiOrgReportingCredentials(canRead);
  const remove = useDeleteOpenAiOrgReportingCredential();
  const [form, setForm] = useState<FormState | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const addRef = useRef<HTMLButtonElement>(null);
  if (!canRead) return null;
  const entries = credentials.data?.credentials ?? [];
  const open = (next: FormState) => {
    openerRef.current =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    setForm(next);
  };
  const close = () => {
    setForm(null);
    // The Add button is hidden while the form is open, so wait for it.
    requestAnimationFrame(() =>
      (openerRef.current?.isConnected
        ? openerRef.current
        : addRef.current
      )?.focus(),
    );
  };
  const body = () => {
    if (isPermissionDenied(credentials.error))
      return <PermissionState headingLevel={4} />;
    if (!credentials.data && credentials.isError)
      return (
        <Notice
          tone="danger"
          title="The reporting keys could not be loaded"
          action={
            <Button
              loading={credentials.isFetching}
              onClick={() => void credentials.refetch()}
            >
              Retry
            </Button>
          }
        />
      );
    if (!credentials.data) return <LoadingRows />;
    if (entries.length === 0)
      return form ? null : (
        <p className="text-body text-text-muted">
          No reporting keys yet. Without one, OpenAI API key upstreams show the
          usage cc-lb counted itself.
        </p>
      );
    return (
      <ul className="border-t border-subtle @container">
        {entries.map((entry) => {
          const status = STATUS_TEXT[entry.status] ?? {
            text: 'Failed',
            tone: 'text-danger-text',
          };
          return (
            <li
              key={entry.organization_id}
              className="grid min-h-12 grid-cols-1 gap-x-6 gap-y-1 border-b border-subtle py-2.5 @xl:grid-cols-[minmax(0,1fr)_auto] @xl:items-center"
            >
              <div className="flex min-w-0 flex-col gap-0.5 [overflow-wrap:anywhere]">
                <div className="flex flex-wrap items-baseline gap-x-3">
                  <span className="text-body font-medium text-text">
                    {entry.label || entry.organization_id}
                  </span>
                  <span className={cx('text-body-sm', status.tone)}>
                    {status.text}
                  </span>
                </div>
                <div className="flex flex-wrap gap-x-3 font-mono text-[0.78125rem] leading-5 text-text-muted">
                  {entry.label ? <span>{entry.organization_id}</span> : null}
                  <span>{entry.redacted_hint}</span>
                </div>
              </div>
              {canUpdate ? (
                <div className="flex items-center gap-1 @max-xl:-ml-3">
                  <Button
                    variant="ghost"
                    aria-label={`Replace the key of ${entry.organization_id}`}
                    onClick={() =>
                      open({
                        orgId: entry.organization_id,
                        label: entry.label ?? '',
                        key: '',
                        replaces: entry.organization_id,
                      })
                    }
                  >
                    Replace key
                  </Button>
                  <OverflowMenu
                    label={`More actions for ${entry.organization_id}`}
                    items={[
                      {
                        id: 'remove',
                        label: 'Remove reporting key',
                        tone: 'danger',
                        onSelect: () => {
                          remove.reset();
                          setRemoving(entry.organization_id);
                        },
                      },
                    ]}
                  />
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
    );
  };
  return (
    <PlaceGroup
      title="OpenAI reporting keys"
      description="An organization admin key lets cc-lb read the usage and cost OpenAI reports. Used only for upstreams with the same organization ID."
      action={
        canUpdate && !form ? (
          <Button
            ref={addRef}
            data-testid="openai-org-cred-add"
            iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
            onClick={() =>
              open({ orgId: '', label: '', key: '', replaces: null })
            }
          >
            Add reporting key
          </Button>
        ) : null
      }
    >
      <div className="@container">
        {form && canUpdate ? (
          <ReportingKeyForm key={form.orgId} initial={form} onClose={close} />
        ) : null}
        {body()}
      </div>
      <ImpactDialog
        open={removing !== null}
        title={`Remove the reporting key of ${removing ?? ''}?`}
        stops={[
          'Upstreams of this organization stop reading the usage and cost OpenAI reports until you add a new key.',
        ]}
        lost={['The stored key. cc-lb cannot show or restore it.']}
        confirmLabel="Remove reporting key"
        pending={remove.isPending}
        error={
          remove.isError
            ? remove.error instanceof Error && remove.error.message
              ? remove.error.message
              : 'The key could not be removed.'
            : undefined
        }
        onCancel={() => setRemoving(null)}
        onConfirm={() => {
          if (!removing) return;
          remove.mutate(removing, {
            onSuccess: () => {
              toast.success(`Reporting key of ${removing} removed`);
              setRemoving(null);
            },
          });
        }}
      />
    </PlaceGroup>
  );
}

export function ProviderCredentials() {
  return (
    <>
      <PlaceHeading
        title="Provider credentials"
        description="Sign-ins to providers that several upstreams share."
      />
      <WorkloadIdentities />
      <ReportingKeys />
    </>
  );
}
