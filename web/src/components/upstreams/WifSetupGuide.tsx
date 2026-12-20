import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  ExternalLink,
  Minus,
  X,
} from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import {
  inspectWifStage1,
  type WifPreflightStageResult,
  type WifStage1InspectResponse,
  type WifTargetProvider,
} from '../../lib/api';
import { PROVIDER_LABELS, type ProviderFamily } from '../../lib/providers';
import { useCopyButton } from '../../lib/useCopyButton';
import {
  Button,
  buttonClassName,
  cx,
  Notice,
  Skeleton,
} from '../ui/primitives';

/** Render inline backtick spans from backend guide copy as styled <code> tags. */
function renderInlineCode(text: string): ReactNode {
  if (!text.includes('`')) return text;
  const parts = text.split(/(`[^`]+`)/g);
  return parts.map((part, idx) =>
    part.startsWith('`') && part.endsWith('`') && part.length >= 2 ? (
      <code
        key={`${idx}-${part}`}
        className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data text-text"
      >
        {part.slice(1, -1)}
      </code>
    ) : (
      part
    ),
  );
}

function FieldCopyRow({
  label,
  value,
  copyable,
  hint,
}: {
  label: string;
  value: string;
  copyable: boolean;
  hint?: string | null;
}) {
  const { copied, copy } = useCopyButton();
  return (
    <div className="flex min-w-0 items-center justify-between gap-2 rounded-sm border border-subtle bg-bg px-2.5 py-1.5">
      <div className="min-w-0">
        <div className="text-caption font-medium text-text-faint">{label}</div>
        <div className="break-all font-mono text-data text-text">{value}</div>
        {hint ? (
          <div className="text-caption text-text-muted">{hint}</div>
        ) : null}
      </div>
      {copyable ? (
        <Button
          size="sm"
          variant="ghost"
          aria-label={`Copy ${label}`}
          iconLeft={copied ? <Check className="text-ok" /> : <Copy />}
          onClick={() => void copy(value)}
        >
          {copied ? 'Copied' : 'Copy'}
        </Button>
      ) : null}
    </div>
  );
}

function StepCliBlock({
  label,
  command,
  defaultExpanded,
}: {
  label: string;
  command: string;
  defaultExpanded: boolean;
}) {
  const [open, setOpen] = useState(defaultExpanded);
  const { copied, copy } = useCopyButton();

  useEffect(() => {
    setOpen(defaultExpanded);
  }, [defaultExpanded]);

  return (
    <div className="pt-1">
      <SdkButton
        type="button"
        className="inline-flex min-h-7 max-md:min-h-10 items-center gap-1.5 text-caption font-medium text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        {open ? (
          <ChevronDown className="size-3.5" aria-hidden="true" />
        ) : (
          <ChevronRight className="size-3.5" aria-hidden="true" />
        )}
        {label}
      </SdkButton>
      {open ? (
        <div className="mt-1.5 overflow-hidden rounded-sm border border-subtle bg-bg">
          <div className="flex items-center justify-between border-b border-subtle px-2.5 py-1 text-caption text-text-muted">
            <span>CLI</span>
            <Button
              size="sm"
              variant="ghost"
              aria-label={`Copy ${label}`}
              iconLeft={copied ? <Check className="text-ok" /> : <Copy />}
              onClick={() => void copy(command)}
            >
              {copied ? 'Copied' : 'Copy'}
            </Button>
          </div>
          <pre className="overflow-x-auto p-2.5 font-mono text-data text-text">
            {command}
          </pre>
        </div>
      ) : null}
    </div>
  );
}

export function WifSetupGuide({
  identityId,
  provider,
  displayLabel,
  targetProvider,
  exchangeKind,
  onInspectChange,
}: {
  identityId: string;
  provider: ProviderFamily;
  /** Target-aware label (e.g. "Vertex AI" vs "Gemini Direct API"). */
  displayLabel?: string;
  targetProvider?: WifTargetProvider;
  exchangeKind?: string;
  onInspectChange?: (response: WifStage1InspectResponse | null) => void;
}) {
  const [data, setData] = useState<WifStage1InspectResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const resolvedTargetProvider: WifTargetProvider =
    targetProvider ??
    (provider === 'gemini'
      ? 'vertex'
      : provider === 'openai'
        ? 'openai'
        : 'anthropic');

  const activeData =
    data &&
    data.identity_id === identityId &&
    data.provider === resolvedTargetProvider &&
    (!exchangeKind || data.exchange_kind === exchangeKind)
      ? data
      : null;

  useEffect(() => {
    if (!identityId) {
      setData(null);
      setError(null);
      setLoading(false);
      onInspectChange?.(null);
      return;
    }
    let cancelled = false;
    const controller = new AbortController();
    setData(null);
    setError(null);
    setLoading(true);
    onInspectChange?.(null);

    inspectWifStage1(
      {
        identity_id: identityId,
        provider: resolvedTargetProvider,
        exchange_kind: exchangeKind,
      },
      { signal: controller.signal },
    )
      .then((res) => {
        if (cancelled || controller.signal.aborted) return;
        setData(res);
        onInspectChange?.(res);
      })
      .catch((err) => {
        if (cancelled || controller.signal.aborted) return;
        setData(null);
        setError(
          err instanceof Error
            ? err.message
            : 'Could not inspect identity claims',
        );
        onInspectChange?.(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });

    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [identityId, resolvedTargetProvider, exchangeKind, onInspectChange]);

  return (
    <div className="well flex flex-col gap-3.5 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-label text-text">
            {displayLabel ?? PROVIDER_LABELS[provider]} console steps
          </div>
          <div className="text-caption text-text-faint">
            Using{' '}
            <span className="font-mono text-text-muted">{identityId}</span>
          </div>
        </div>
        {activeData ? (
          <a
            href={activeData.console_url}
            target="_blank"
            rel="noopener noreferrer"
            className={cx(buttonClassName('secondary', 'sm'), 'shrink-0')}
          >
            {activeData.console_label}
            <ExternalLink className="size-3.5 shrink-0" strokeWidth={1.75} />
          </a>
        ) : null}
      </div>

      {error ? <Notice tone="danger">{error}</Notice> : null}

      {identityId && (loading || (!activeData && !error)) ? (
        <Skeleton className="h-32 w-full" />
      ) : activeData ? (
        !activeData.compatible ? (
          <Notice tone="warning" role="alert">
            <div className="font-medium text-text">
              {activeData.incompatibility_reason ??
                'This identity is incompatible with the selected provider.'}
            </div>
            {activeData.recommended_alternative ? (
              <div className="mt-1 text-caption text-text-muted">
                {activeData.recommended_alternative}
              </div>
            ) : null}
          </Notice>
        ) : (
          <>
            {!activeData.probe_ok && activeData.probe_error ? (
              <Notice tone="info">
                Live Stage 1 claim lookup unavailable ({activeData.probe_error}
                ). Showing guidance from deployment configuration.
              </Notice>
            ) : null}

            {activeData.warnings.map((warning) => (
              <Notice key={warning} tone="warning">
                {warning}
              </Notice>
            ))}

            <ol className="flex flex-col gap-3.5">
              {activeData.registration_steps.map((step, index) => (
                <li
                  key={step.title}
                  className="relative flex items-start gap-2.5"
                >
                  {index < activeData.registration_steps.length - 1 ? (
                    <span
                      aria-hidden="true"
                      className="absolute left-[9px] top-5 -bottom-3.5 w-px bg-overlay-4"
                    />
                  ) : null}
                  <span className="relative mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-subtle-strong bg-bg text-caption font-medium tabular-nums text-text-muted">
                    {index + 1}
                  </span>
                  <div className="min-w-0 flex-1 flex flex-col gap-1.5">
                    <div className="text-body-sm font-medium text-text leading-5">
                      {renderInlineCode(step.title)}
                    </div>
                    {step.action ? (
                      <div className="text-caption text-text-muted">
                        {renderInlineCode(step.action)}
                      </div>
                    ) : null}
                    {step.fields.length > 0 ? (
                      <div className="grid grid-cols-1 gap-1.5 pt-0.5">
                        {step.fields.map((field) => (
                          <FieldCopyRow
                            key={`${step.title}:${field.label}`}
                            label={field.label}
                            value={field.value}
                            copyable={field.copyable}
                            hint={field.hint}
                          />
                        ))}
                      </div>
                    ) : null}
                    {step.note ? (
                      <div className="text-caption text-text-faint">
                        {renderInlineCode(step.note)}
                      </div>
                    ) : null}
                    {step.cli_command ? (
                      <StepCliBlock
                        key={`${step.title}:${step.cli_command}`}
                        label={step.cli_label ?? 'Show CLI command'}
                        command={step.cli_command}
                        defaultExpanded={step.cli_expanded_by_default}
                      />
                    ) : null}
                  </div>
                </li>
              ))}
            </ol>
          </>
        )
      ) : null}
    </div>
  );
}

const STAGE_META: ReadonlyArray<{
  key: 'stage1' | 'stage2' | 'stage3';
  label: string;
}> = [
  { key: 'stage1', label: 'Workload token' },
  { key: 'stage2', label: 'Provider exchange' },
  { key: 'stage3', label: 'API probe' },
];

export function WifPreflightStages({
  stages,
  verdict,
  detail,
}: {
  stages: {
    stage1: WifPreflightStageResult;
    stage2: WifPreflightStageResult;
    stage3: WifPreflightStageResult;
  };
  verdict: 'ok' | 'failed';
  detail?: string | null;
}) {
  const failingDetail =
    verdict !== 'ok'
      ? STAGE_META.map(({ key }) => stages[key]).find(
          (item) => item.status === 'failed',
        )?.detail
      : null;
  const showTrailingDetail =
    verdict !== 'ok' && Boolean(detail) && detail !== failingDetail;

  return (
    <div
      className="well flex flex-col gap-2 p-2.5"
      data-testid="wif-preflight-stages"
      role={verdict === 'failed' ? 'alert' : 'status'}
      aria-live={verdict === 'failed' ? 'assertive' : 'polite'}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        {STAGE_META.map(({ key, label }) => {
          const item = stages[key];
          const pillClass =
            item.status === 'passed'
              ? 'border-traffic-success/40 bg-traffic-success/10 text-traffic-success-text'
              : item.status === 'failed'
                ? 'border-danger/40 bg-danger/10 text-danger-text'
                : item.status === 'unverified'
                  ? 'border-warn/40 bg-warn/10 text-warn-text'
                  : 'border-subtle bg-panel text-text-faint';
          const Icon =
            item.status === 'passed'
              ? Check
              : item.status === 'failed'
                ? X
                : item.status === 'unverified'
                  ? AlertTriangle
                  : Minus;
          const srStatus =
            item.status === 'passed'
              ? 'passed'
              : item.status === 'failed'
                ? 'failed'
                : item.status === 'unverified'
                  ? 'unverified'
                  : 'skipped';
          return (
            <span
              key={key}
              className={cx(
                'inline-flex items-center gap-1 rounded-sm border px-2 py-0.5 text-caption font-medium tabular-nums',
                pillClass,
              )}
              title={`${item.detail}${item.summary ? ` (${item.summary})` : ''}`}
            >
              <Icon
                className="size-3 shrink-0"
                strokeWidth={1.75}
                aria-hidden="true"
              />
              <span className="sr-only">{srStatus}: </span>
              {label}
            </span>
          );
        })}
      </div>
      {STAGE_META.map(({ key, label }) => {
        const item = stages[key];
        if (item.status !== 'failed' && item.status !== 'unverified') {
          return null;
        }
        return (
          <div
            key={`${key}-detail`}
            className={cx(
              'text-caption',
              item.status === 'failed' ? 'text-danger-text' : 'text-warn-text',
            )}
          >
            <span className="font-medium">{label}:</span> {item.detail}
            {item.summary ? ` (${item.summary})` : ''}
          </div>
        );
      })}
      {showTrailingDetail ? (
        <Notice tone="danger" role="alert">
          {detail}
        </Notice>
      ) : null}
    </div>
  );
}
