import { Input } from '@ui-sdk/react/input';
import { Search } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../../lib/api';
import type {
  OpenaiOauthCompatOverride,
  OpenaiOauthCompatPolicy,
  Principal,
} from '../../../lib/queries';
import {
  useConfigEditor,
  usePrincipalWritePending,
  useUpdatePrincipalOpenaiOauthCompat,
} from '../../../lib/queries';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import {
  Badge,
  Button,
  ConfirmDialog,
  cx,
  Drawer,
  INPUT_SM_CLASS,
} from '../../ui/primitives';
import { Select, type SelectOption } from '../../ui/Select';

const SERVER_DEFAULTS: OpenaiOauthCompatPolicy = {
  store_true: 'coerce',
  sampling: 'drop',
  logprobs: 'drop',
  truncation_auto: 'emulate',
  prompt_cache_in_memory: 'drop',
  prompt_cache_breakpoint: 'drop',
  prompt_cache_options: 'drop',
  system_message_type: 'drop',
  service_tier: 'coerce',
  web_search_preview: 'coerce',
  metadata: 'drop_echo',
  max_tool_calls: 'drop',
  background: 'drop',
  hosted_tools: 'drop_tool',
  compact: 'emulate',
  chat_n: 'emulate',
  chat_stop: 'emulate',
  chat_seed_penalties: 'drop',
  transcription: 'disabled',
};

type CompatKey = keyof OpenaiOauthCompatPolicy;
type CompatValue = OpenaiOauthCompatPolicy[CompatKey];

type CompatField = {
  key: CompatKey;
  label: string;
  description: string;
  values: readonly CompatValue[];
};

const FIELDS: readonly CompatField[] = [
  {
    key: 'store_true',
    label: 'Store requests marked true',
    description: 'Controls requests that ask OpenAI to store a response.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'sampling',
    label: 'Sampling controls',
    description: 'Handles temperature and top-p on subscription upstreams.',
    values: ['drop', 'reject'],
  },
  {
    key: 'logprobs',
    label: 'Log probabilities',
    description: 'Handles log-probability fields in responses requests.',
    values: ['drop', 'reject'],
  },
  {
    key: 'truncation_auto',
    label: 'Automatic truncation',
    description: 'Handles truncation: auto when context is too large.',
    values: ['emulate', 'drop', 'reject'],
  },
  {
    key: 'prompt_cache_in_memory',
    label: 'In-memory prompt cache retention',
    description: 'Handles requests that ask for in-memory prompt caching.',
    values: ['drop', 'reject'],
  },
  {
    key: 'prompt_cache_breakpoint',
    label: 'Prompt cache breakpoints',
    description:
      'Handles plain prompt-cache breakpoint markers on default prompt-cache requests. Markers in requests with explicit, TTL, or unknown cache options are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'prompt_cache_options',
    label: 'Implicit prompt cache options',
    description:
      'Handles prompt_cache_options that are empty or only set mode: implicit. Explicit, TTL, or unknown options are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'system_message_type',
    label: 'System message type',
    description:
      'Handles type: message on role: system input items. Role, content, and order are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'service_tier',
    label: 'Service tier',
    description: 'Handles auto and flex service-tier requests.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'web_search_preview',
    label: 'Web search preview tool',
    description: 'Handles the preview web-search tool on responses.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'metadata',
    label: 'Request metadata',
    description: 'Controls metadata, user, and safety identifier fields.',
    values: ['drop_echo', 'drop', 'reject'],
  },
  {
    key: 'max_tool_calls',
    label: 'Maximum tool calls',
    description: 'Handles the max tool calls request limit.',
    values: ['drop', 'reject'],
  },
  {
    key: 'background',
    label: 'Background responses',
    description: 'Handles background responses without an API-key upstream.',
    values: ['drop', 'reject'],
  },
  {
    key: 'hosted_tools',
    label: 'Hosted tools',
    description: 'Handles file search and code interpreter tools.',
    values: ['drop_tool', 'reject'],
  },
  {
    key: 'compact',
    label: 'Compact responses',
    description: 'Handles the responses compact endpoint.',
    values: ['emulate', 'reject'],
  },
  {
    key: 'chat_n',
    label: 'Multiple chat choices',
    description: 'Handles Chat Completions requests with n greater than one.',
    values: ['emulate', 'reject'],
  },
  {
    key: 'chat_stop',
    label: 'Chat stop sequences',
    description: 'Handles stop sequences in Chat Completions requests.',
    values: ['emulate', 'drop', 'reject'],
  },
  {
    key: 'chat_seed_penalties',
    label: 'Chat seed and penalties',
    description: 'Handles seed, frequency penalty, and presence penalty.',
    values: ['drop', 'reject'],
  },
  {
    key: 'transcription',
    label: 'Audio transcription',
    description:
      'Controls audio transcription through the subscription dictation endpoint. The upstream keeps submitted audio for 30 days.',
    values: ['disabled', 'enabled'],
  },
];

const VALUE_LABELS: Record<string, string> = {
  coerce: 'Coerce to a supported value',
  reject: 'Reject the request',
  drop: 'Ignore the unsupported option',
  emulate: 'Emulate support',
  drop_echo: 'Remove upstream, echo in response',
  drop_tool: 'Remove the hosted tool',
  passthrough: 'Forward unchanged',
  disabled: 'Disabled',
  enabled: 'Enabled',
};

function valueLabel(value: string): string {
  return VALUE_LABELS[value] ?? value;
}

function copyOverride(
  value: Principal['openai_oauth_compat'],
): OpenaiOauthCompatOverride {
  return value ? { ...value } : {};
}

function overridesEqual(
  left: OpenaiOauthCompatOverride,
  right: OpenaiOauthCompatOverride,
): boolean {
  return FIELDS.every((field) => left[field.key] === right[field.key]);
}

export function countOpenaiOauthCompatOverrides(
  value: Principal['openai_oauth_compat'],
): number {
  if (!value) return 0;
  return Object.values(value).filter((v) => v !== undefined).length;
}

function useOpenaiOauthCompatForm(principal: Principal) {
  const updateSettings = useUpdatePrincipalOpenaiOauthCompat();
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const configQuery = useConfigEditor();
  const [transcriptionConfirmOpen, setTranscriptionConfirmOpen] =
    useState(false);
  const [draft, setDraft] = useState<OpenaiOauthCompatOverride>(() =>
    copyOverride(principal.openai_oauth_compat),
  );
  const [resetOpen, setResetOpen] = useState(false);

  useEffect(() => {
    setDraft(copyOverride(principal.openai_oauth_compat));
  }, [principal.openai_oauth_compat]);

  const configuredPolicy =
    configQuery.data?.effective_config?.openai_oauth_compat;
  // Without the server policy the inherited values are unknown, so the card
  // must not present defaults as if the server had reported them.
  const policyUnavailable =
    !configQuery.isLoading &&
    (configQuery.isError ||
      !configuredPolicy ||
      typeof configuredPolicy !== 'object');
  const serverPolicy = useMemo(() => {
    if (!configuredPolicy || typeof configuredPolicy !== 'object') {
      return SERVER_DEFAULTS;
    }
    return {
      ...SERVER_DEFAULTS,
      ...(configuredPolicy as Partial<OpenaiOauthCompatPolicy>),
    };
  }, [configuredPolicy]);

  const changed = !overridesEqual(
    draft,
    copyOverride(principal.openai_oauth_compat),
  );
  const overrideCount = Object.values(draft).filter(
    (value) => value !== undefined,
  ).length;
  const hasOverrides = overrideCount > 0;
  const controlsDisabled =
    updateSettings.isPending ||
    principalWritePending ||
    configQuery.isLoading ||
    policyUnavailable;

  const handleSave = () => {
    if (!changed || controlsDisabled) return;
    updateSettings.mutate(
      {
        id: principal.id,
        expected_revision: principal.revision,
        openai_oauth_compat: draft,
      },
      {
        onSuccess: () => toast.success('OpenAI compatibility settings saved'),
        onError: (error) => {
          if (
            error instanceof ApiError &&
            (error.status === 409 || error.status === 412)
          ) {
            toast.error(
              'Principal was modified by another user. Please refresh and try again.',
            );
          } else {
            toast.error(
              error instanceof Error
                ? error.message
                : 'Failed to update compatibility settings',
            );
          }
        },
      },
    );
  };

  const handleReset = () => {
    if (controlsDisabled) return;
    updateSettings.mutate(
      {
        id: principal.id,
        expected_revision: principal.revision,
        openai_oauth_compat: null,
      },
      {
        onSuccess: () => {
          setResetOpen(false);
          setDraft({});
          toast.success('OpenAI compatibility settings reset');
        },
        onError: (error) => {
          if (
            error instanceof ApiError &&
            (error.status === 409 || error.status === 412)
          ) {
            toast.error(
              'Principal was modified by another user. Please refresh and try again.',
            );
          } else {
            toast.error(
              error instanceof Error
                ? error.message
                : 'Failed to reset compatibility settings',
            );
          }
        },
      },
    );
  };
  const applyDraftValue = (field: CompatField, value: string) => {
    setDraft((current) => {
      const next = { ...current };
      if (value === '') delete next[field.key];
      else next[field.key] = value as never;
      return next;
    });
  };

  return {
    draft,
    setDraft,
    serverPolicy,
    policyUnavailable,
    changed,
    overrideCount,
    hasOverrides,
    controlsDisabled,
    updatePending: updateSettings.isPending,
    resetOpen,
    setResetOpen,
    transcriptionConfirmOpen,
    setTranscriptionConfirmOpen,
    handleSave,
    handleReset,
    applyDraftValue,
  };
}

function OpenaiOauthCompatRows({
  form,
  fields,
}: {
  form: ReturnType<typeof useOpenaiOauthCompatForm>;
  fields: readonly CompatField[];
}) {
  return (
    <>
      {form.policyUnavailable ? (
        <p
          role="status"
          data-testid="openai-oauth-compat-policy-unavailable"
          className="text-caption text-warn-text"
        >
          The server compatibility policy could not be loaded, so inherited
          values are unknown. Settings stay read-only until it loads.
        </p>
      ) : null}
      <div className="divide-y divide-row border-y border-row">
        {fields.length === 0 ? (
          <p className="py-4 text-body-sm text-text-muted">
            No matching compatibility fields.
          </p>
        ) : (
          fields.map((field) => {
            const serverValue = form.serverPolicy[field.key] as string;
            const overrideValue = form.draft[field.key] as string | undefined;
            const effectiveValue = overrideValue ?? serverValue;
            const options: readonly SelectOption[] = field.values.map(
              (value) => ({
                value,
                label: valueLabel(value),
              }),
            );
            return (
              <div
                key={field.key}
                data-testid={`openai-oauth-compat-row-${field.key}`}
                className="grid gap-y-1.5 gap-x-4 py-2.5 md:grid-cols-[minmax(0,1fr)_minmax(14rem,22rem)] md:items-center"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-1.5 text-label text-text">
                    <span>{field.label}</span>
                    <HelpIcon
                      tone={
                        field.key === 'transcription' &&
                        effectiveValue === 'enabled'
                          ? 'warn'
                          : 'help'
                      }
                      label={`${field.label} details`}
                      text={field.description}
                    />
                    {overrideValue !== undefined ? (
                      <Badge tone="neutral">Override</Badge>
                    ) : null}
                  </div>
                </div>
                <Select
                  size="sm"
                  value={overrideValue ?? ''}
                  options={options}
                  allLabel={
                    form.policyUnavailable
                      ? 'Inherit (server value unavailable)'
                      : `Inherit (server: ${valueLabel(serverValue)})`
                  }
                  aria-label={field.label}
                  disabled={form.controlsDisabled}
                  data-testid={`openai-oauth-compat-select-${field.key}`}
                  onChange={(value) => {
                    if (
                      field.key === 'transcription' &&
                      value === 'enabled' &&
                      effectiveValue !== 'enabled'
                    ) {
                      form.setTranscriptionConfirmOpen(true);
                      return;
                    }
                    form.applyDraftValue(field, value);
                  }}
                />
              </div>
            );
          })
        )}
      </div>
    </>
  );
}

function OpenaiOauthCompatDialogs({
  form,
}: {
  form: ReturnType<typeof useOpenaiOauthCompatForm>;
}) {
  return (
    <>
      <ConfirmDialog
        open={form.resetOpen}
        onOpenChange={form.setResetOpen}
        title="Reset OpenAI compatibility settings?"
        description="This removes every per-principal override and makes all rows inherit the current server policy."
        confirmLabel="Reset all"
        destructive
        pending={form.updatePending}
        closeOnConfirm={false}
        onConfirm={form.handleReset}
      />
      <ConfirmDialog
        open={form.transcriptionConfirmOpen}
        onOpenChange={form.setTranscriptionConfirmOpen}
        title="Enable audio transcription?"
        description="The ChatGPT subscription upstream keeps submitted audio for 30 days. Enable transcription only if that retention is acceptable."
        confirmLabel="Enable transcription"
        onConfirm={() => {
          form.setDraft((current) => ({
            ...current,
            transcription: 'enabled',
          }));
          form.setTranscriptionConfirmOpen(false);
        }}
      />
    </>
  );
}

export function OpenaiOauthCompatDrawer({
  principal,
  open,
  onOpenChange,
}: {
  principal: Principal;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const form = useOpenaiOauthCompatForm(principal);
  const [search, setSearch] = useState('');
  const [overridesOnly, setOverridesOnly] = useState(false);

  useEffect(() => {
    if (open) {
      setSearch('');
      setOverridesOnly(form.hasOverrides);
    }
  }, [open, form.hasOverrides]);

  const filteredFields = useMemo(() => {
    const q = search.trim().toLowerCase();
    return FIELDS.filter((field) => {
      if (overridesOnly && form.draft[field.key] === undefined) return false;
      if (
        q &&
        !`${field.label} ${field.key} ${field.description}`
          .toLowerCase()
          .includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [search, overridesOnly, form.draft]);

  return (
    <>
      <Drawer
        open={open}
        onOpenChange={onOpenChange}
        width="lg"
        title="Public OpenAI API compatibility"
        description={
          form.hasOverrides
            ? `${form.overrideCount} override${form.overrideCount === 1 ? '' : 's'} active`
            : `Inheriting server defaults across ${FIELDS.length} fields`
        }
        footer={
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button
              variant="secondary"
              size="sm"
              disabled={form.controlsDisabled || !form.hasOverrides}
              onClick={() => form.setResetOpen(true)}
            >
              Reset to defaults
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={form.controlsDisabled || !form.changed}
              onClick={form.handleSave}
            >
              Save changes
            </Button>
          </div>
        }
      >
        <div
          className="space-y-4 p-4 md:p-5"
          data-testid="openai-oauth-compat-drawer"
        >
          <div className="flex flex-wrap items-center gap-2">
            <label className="relative min-w-[12rem] flex-1">
              <span className="sr-only">Search compatibility fields</span>
              <Search
                aria-hidden="true"
                strokeWidth={1.75}
                className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-text-faint"
              />
              <Input
                type="search"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder={`Search ${FIELDS.length} compatibility fields`}
                className={cx(INPUT_SM_CLASS, 'w-full pl-8')}
                data-testid="openai-oauth-compat-search"
              />
            </label>
            <Button
              size="sm"
              variant={overridesOnly ? 'secondary' : 'ghost'}
              aria-pressed={overridesOnly}
              onClick={() => setOverridesOnly((v) => !v)}
              data-testid="openai-oauth-compat-overrides-toggle"
            >
              Overrides only ({form.overrideCount})
            </Button>
          </div>
          <OpenaiOauthCompatRows form={form} fields={filteredFields} />
        </div>
      </Drawer>
      <OpenaiOauthCompatDialogs form={form} />
    </>
  );
}

export function OpenaiOauthCompatCard({ principal }: { principal: Principal }) {
  const form = useOpenaiOauthCompatForm(principal);

  return (
    <>
      <DetailSection
        span="full"
        collapsible
        defaultOpen={form.hasOverrides}
        data-testid="openai-oauth-compat-card"
        title={
          <span className="inline-flex flex-wrap items-center gap-2">
            <span>Public OpenAI API compatibility</span>
            <Badge tone={form.hasOverrides ? 'accent' : 'neutral'}>
              {form.hasOverrides
                ? `${form.overrideCount} override${form.overrideCount === 1 ? '' : 's'}`
                : 'Server defaults'}
            </Badge>
          </span>
        }
      >
        <OpenaiOauthCompatRows form={form} fields={FIELDS} />
        <div className="flex flex-wrap items-center justify-end max-md:justify-start gap-2 pt-3">
          <Button
            variant="secondary"
            size="sm"
            disabled={form.controlsDisabled || !form.hasOverrides}
            onClick={() => form.setResetOpen(true)}
          >
            Reset to defaults
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={form.controlsDisabled || !form.changed}
            onClick={form.handleSave}
          >
            Save changes
          </Button>
        </div>
      </DetailSection>
      <OpenaiOauthCompatDialogs form={form} />
    </>
  );
}
