import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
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
import { CodeBlock, CopyField } from '../kit/CopyField';
import { buttonClassName, cx, Notice, Skeleton } from '../ui/primitives';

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

function RegistrationField({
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
  if (copyable) {
    return <CopyField label={label} value={value} note={hint ?? undefined} />;
  }
  return (
    <div className="min-w-0">
      <div className="text-label text-text-muted">{label}</div>
      <div className="mt-0.5 font-mono text-[0.8125rem] leading-5 text-text wrap-anywhere">
        {value}
      </div>
      {hint ? <div className="text-caption text-text-faint">{hint}</div> : null}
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
  const Chevron = open ? ChevronDown : ChevronRight;

  useEffect(() => {
    setOpen(defaultExpanded);
  }, [defaultExpanded]);

  return (
    <div className="flex flex-col items-start gap-2">
      <SdkButton
        type="button"
        className="inline-flex min-h-8 items-center gap-1.5 rounded-xs text-body-sm font-medium text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <Chevron className="size-4" strokeWidth={1.75} aria-hidden="true" />
        {label}
      </SdkButton>
      {open ? (
        <CodeBlock
          className="w-full"
          label="Command"
          code={command}
          copyLabel={`Copy ${label}`}
        />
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
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <p className="min-w-0 text-body text-text-muted">
          In the {displayLabel ?? PROVIDER_LABELS[provider]} console, trust the
          identity{' '}
          <span className="font-mono text-[0.8125rem] text-text">
            {identityId}
          </span>
          .
        </p>
        {activeData ? (
          <a
            href={activeData.console_url}
            target="_blank"
            rel="noopener noreferrer"
            className={cx(buttonClassName(), 'shrink-0')}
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
              <div className="mt-1 text-body-sm">
                {activeData.recommended_alternative}
              </div>
            ) : null}
          </Notice>
        ) : (
          <>
            {!activeData.probe_ok && activeData.probe_error ? (
              <Notice tone="info">
                The identity could not be read live ({activeData.probe_error}).
                These steps use the server settings instead.
              </Notice>
            ) : null}

            {activeData.warnings.map((warning) => (
              <Notice key={warning} tone="warning">
                {warning}
              </Notice>
            ))}

            <ol className="flex flex-col gap-5">
              {activeData.registration_steps.map((step, index) => (
                <li
                  key={step.title}
                  className="grid grid-cols-[1.5rem_minmax(0,1fr)] gap-x-3"
                >
                  <span
                    aria-hidden="true"
                    className="inline-flex size-6 items-center justify-center rounded-full bg-raise text-caption tabular-nums text-text-muted"
                  >
                    {index + 1}
                  </span>
                  <div className="flex min-w-0 flex-col gap-2 pt-0.5">
                    <div className="text-body font-medium text-text">
                      {renderInlineCode(step.title.replace(/^Step \d+ · /, ''))}
                    </div>
                    {step.action ? (
                      <div className="max-w-[65ch] text-body-sm text-text-muted">
                        {renderInlineCode(step.action)}
                      </div>
                    ) : null}
                    {step.fields.length > 0 ? (
                      <div className="flex flex-col gap-3">
                        {step.fields.map((field) => (
                          <RegistrationField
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
                      <div className="max-w-[65ch] text-body-sm text-text-faint">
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
  { key: 'stage3', label: 'Test request' },
];

const STAGE_RESULT: Record<
  WifPreflightStageResult['status'],
  { Icon: typeof Check; word: string; tone: string }
> = {
  passed: { Icon: Check, word: 'passed', tone: 'text-traffic-success-text' },
  failed: { Icon: X, word: 'failed', tone: 'text-danger-text' },
  unverified: {
    Icon: AlertTriangle,
    word: 'not verified',
    tone: 'text-warn-text',
  },
  skipped: { Icon: Minus, word: 'skipped', tone: 'text-text-faint' },
};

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
      className="flex flex-col gap-3"
      data-testid="wif-preflight-stages"
      role={verdict === 'failed' ? 'alert' : 'status'}
      aria-live={verdict === 'failed' ? 'assertive' : 'polite'}
    >
      <ol className="flex flex-col gap-1.5">
        {STAGE_META.map(({ key, label }) => {
          const item = stages[key];
          const { Icon, word, tone } = STAGE_RESULT[item.status];
          const explain =
            item.status === 'failed' || item.status === 'unverified';
          return (
            <li key={key} className="flex items-start gap-2 text-body-sm">
              <Icon
                className={cx('mt-px size-4 shrink-0', tone)}
                strokeWidth={1.75}
                aria-hidden="true"
              />
              <span className="min-w-0 text-text-muted wrap-anywhere">
                <span className="font-medium text-text">{label}</span>{' '}
                <span className={tone}>{word}</span>
                {explain
                  ? `. ${item.detail}${item.summary ? ` (${item.summary})` : ''}`
                  : item.summary
                    ? `, ${item.summary}`
                    : ''}
              </span>
            </li>
          );
        })}
      </ol>
      {showTrailingDetail ? (
        <Notice tone="danger" role="alert">
          {detail}
        </Notice>
      ) : null}
    </div>
  );
}
