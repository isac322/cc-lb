// Presentational building blocks shared by every connect path (Claude sign-in
// and API key), so the paths differ in choreography, not in how a single
// concept is rendered.

import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { Radio, RadioIndicator } from '@ui-sdk/react/radio';
import {
  Check,
  CheckCircle2,
  ChevronRight,
  Clock,
  Copy,
  ExternalLink,
  Loader2,
  RotateCw,
  ShieldCheck,
} from 'lucide-react';
import {
  type ClipboardEvent,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import type {
  ApiKeyOrgCapability,
  DraftCompleteResponse,
  OAuthProvider,
} from '../../../lib/api';
import { providerPlanLabel } from '../../../lib/providerPlan';
import { PROVIDER_LABELS } from '../../../lib/providers';
import { StepList, type StepListItem } from '../../kit/StepList';
import {
  Badge,
  Button,
  buttonClassName,
  cx,
  Field,
  INPUT_CLASS,
  INPUT_SM_CLASS,
  Modal,
  Notice,
} from '../../ui/primitives';
import { CONSOLE_WORKSPACES_URL } from './apiKeyCopy';
import {
  matchPasteToSession,
  type ParsedOAuthPaste,
  parseOAuthPaste,
} from './parseOAuthPaste';
import {
  type AccountIdentity,
  type ConnectOutcome,
  formatRemaining,
  type OAuthConnectSession,
} from './useOAuthConnectSession';

// ─── Sign-in link ────────────────────────────────────────────────────────────
// A real anchor: the browser treats the click as a user gesture, so it is never
// popup-blocked. Disabled (and visibly so) until the session URL exists.
export function SignInLink({
  session,
  label = 'Sign in with Claude',
  size = 'md',
  onOpened,
  className,
}: {
  session: OAuthConnectSession;
  label?: string;
  size?: 'sm' | 'md' | 'lg';
  onOpened?: () => void;
  className?: string;
}) {
  const ready = session.phase === 'ready' && session.authorizeUrl;
  // The Button primitive's `primary` chrome on a real anchor: this is the
  // step's commit action, rendered as a link so it is never popup-blocked.
  // Until the URL exists it reads as a disabled Button (secondary look).
  if (!ready) {
    return (
      <span
        aria-disabled="true"
        className={cx(
          buttonClassName('secondary', size),
          'control-disabled',
          className,
        )}
      >
        {session.phase === 'starting' ? (
          <Loader2 className="animate-spin" />
        ) : (
          <ExternalLink strokeWidth={1.75} />
        )}
        {session.phase === 'starting' ? 'Preparing sign-in…' : label}
      </span>
    );
  }
  return (
    <a
      href={session.authorizeUrl ?? undefined}
      target="_blank"
      rel="noopener noreferrer"
      onClick={onOpened}
      className={cx(buttonClassName('primary', size), className)}
    >
      <ExternalLink strokeWidth={1.75} />
      {label}
    </a>
  );
}

export function DeviceCodePanel({
  session,
  label = 'Sign in with ChatGPT',
}: {
  session: OAuthConnectSession;
  label?: string;
}) {
  const [copied, setCopied] = useState(false);
  if (!session.userCode) return null;
  return (
    <div className="flex flex-col items-start gap-4">
      <div className="flex w-full max-w-sm flex-col gap-1.5">
        <span className="text-label text-text-muted">Your one-time code</span>
        <div className="flex items-center gap-1 surface-raise rounded-md py-1 pr-1 pl-4">
          <code
            data-agent-secret
            className="min-w-0 flex-1 py-1 font-mono text-lg tracking-[0.12em] text-text"
          >
            {session.userCode}
          </code>
          <Button
            type="button"
            variant="ghost"
            onClick={() => {
              void copyText(session.userCode ?? '').then((ok) => {
                if (ok) setCopied(true);
                else toast.error('Could not copy the sign-in code.');
              });
            }}
          >
            {copied ? (
              <Check className="w-3.5 h-3.5" />
            ) : (
              <Copy className="w-3.5 h-3.5" />
            )}
            {copied ? 'Copied' : 'Copy'}
          </Button>
        </div>
      </div>
      <SignInLink
        session={{ ...session, authorizeUrl: session.verificationUrl }}
        label={label}
        className="w-full sm:w-auto"
      />
      <p
        className={cx(
          'text-body-sm',
          session.completeError ? 'text-danger-text' : 'text-text-muted',
        )}
        role="status"
        aria-live="polite"
      >
        {session.completeError
          ? completeErrorLabel(session.completeError)
          : session.polling
            ? 'Waiting for sign-in…'
            : 'Open the link and enter the code to continue.'}
      </p>
      {session.provider === 'openai' ? (
        <SdkButton
          type="button"
          onClick={() => void session.startBrowser()}
          className={QUIET_LINK_CLASS}
        >
          Device sign-in turned off by your workspace? Use browser sign-in
        </SdkButton>
      ) : null}
    </div>
  );
}

export function BrowserSignInPanel({
  session,
  onOpened,
}: {
  session: OAuthConnectSession;
  onOpened?: () => void;
}) {
  return (
    <div className="flex flex-col items-start gap-3">
      <SignInLink
        session={session}
        label={
          session.provider === 'gemini'
            ? 'Sign in with Google'
            : 'Sign in with ChatGPT'
        }
        className="w-full sm:w-auto"
        onOpened={onOpened}
      />
      <p className="text-body-sm text-text-muted">
        After you approve, the tab lands on a page that won&apos;t load (
        {session.provider === 'gemini' ? 'localhost:51121' : 'localhost:1455'}).
        Copy the full address from that tab&apos;s address bar and paste it in
        the next step.
      </p>
      {onOpened ? (
        <SdkButton
          type="button"
          onClick={onOpened}
          className={QUIET_LINK_CLASS}
        >
          I already have the address
        </SdkButton>
      ) : null}
    </div>
  );
}

// ─── Copy link ───────────────────────────────────────────────────────────────
// For operators signed into Claude in another browser profile. The admin web
// is often served over plain http, where navigator.clipboard is undefined, so
// fall back to the legacy selection-based copy.
export function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    return navigator.clipboard.writeText(text).then(
      () => true,
      () => copyViaSelection(text),
    );
  }
  return Promise.resolve(copyViaSelection(text));
}

function copyViaSelection(text: string): boolean {
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.style.position = 'fixed';
  area.style.opacity = '0';
  document.body.appendChild(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  }
  area.remove();
  return ok;
}

export function CopyLinkButton({
  authorizeUrl,
  label = 'Copy link',
}: {
  authorizeUrl: string | null;
  label?: string;
}) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const id = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(id);
  }, [copied]);
  if (!authorizeUrl) return null;
  return (
    <SdkButton
      type="button"
      title="Open it in the browser profile where the right Claude account is signed in"
      className={cx(QUIET_LINK_CLASS, 'inline-flex items-center gap-1')}
      onClick={() => {
        void copyText(authorizeUrl).then((ok) => {
          if (ok) setCopied(true);
          else
            toast.error(
              'Could not copy. Right-click “Sign in with Claude” and copy the link.',
            );
        });
      }}
    >
      {copied ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
      {copied ? 'Link copied' : label}
    </SdkButton>
  );
}

// ─── Session timer ───────────────────────────────────────────────────────────
export function SessionTimer({
  session,
  className,
}: {
  session: OAuthConnectSession;
  className?: string;
}) {
  if (session.phase === 'expired') {
    return (
      <span
        className={cx(
          'inline-flex items-center gap-1.5 text-caption text-warn-text',
          className,
        )}
      >
        <Clock className="w-3.5 h-3.5" />
        Sign-in link expired
        <SdkButton
          type="button"
          onClick={() => void session.restart()}
          className="inline-flex items-center gap-1 underline underline-offset-2 hover:text-text"
        >
          <RotateCw className="w-3 h-3" />
          Get a new link
        </SdkButton>
      </span>
    );
  }
  if (session.phase !== 'ready') return null;
  const low = session.remainingMs < 120_000;
  return (
    <span
      title="The sign-in link is valid for 15 minutes."
      className={cx(
        'inline-flex items-center gap-1.5 text-caption tabular-nums',
        low ? 'text-warn-text' : 'text-text-faint',
        className,
      )}
    >
      <Clock className="w-3.5 h-3.5" />
      Link valid for {formatRemaining(session.remainingMs)}
    </span>
  );
}

// ─── Start failure ───────────────────────────────────────────────────────────
export function SessionStartError({
  session,
}: {
  session: OAuthConnectSession;
}) {
  if (session.phase !== 'start_failed') return null;
  return (
    <Notice
      tone="danger"
      action={
        <Button size="sm" onClick={() => void session.restart()}>
          Try again
        </Button>
      }
    >
      Could not prepare a sign-in link: {session.startError}
    </Notice>
  );
}

// ─── Paste-anything field ────────────────────────────────────────────────────
// Accepts the code, `code#state`, or the full callback URL. A paste that parses
// cleanly submits immediately; typing requires Enter/Connect.
export function CodePasteField({
  session,
  onSubmit,
  autoFocus = true,
  compact = false,
  placeholder = 'Paste the code from the Claude page',
}: {
  session: OAuthConnectSession;
  onSubmit: (code: string) => void;
  autoFocus?: boolean;
  compact?: boolean;
  placeholder?: string;
}) {
  const [value, setValue] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  const feedbackId = useId();
  const parsed: ParsedOAuthPaste = parseOAuthPaste(value);
  const match = matchPasteToSession(parsed, session.oauthState);
  const disabled = session.phase !== 'ready' || session.completing;
  const invalid =
    session.completeError !== null ||
    parsed.kind === 'invalid' ||
    match === 'other_session';

  useEffect(() => {
    if (autoFocus && session.phase === 'ready') inputRef.current?.focus();
  }, [autoFocus, session.phase]);

  const trySubmit = (raw: string) => {
    const p = parseOAuthPaste(raw);
    if (p.kind !== 'code') return;
    if (matchPasteToSession(p, session.oauthState) === 'other_session') return;
    onSubmit(p.source === 'callback_url' ? raw.trim() : p.code);
  };

  const onPaste = (e: ClipboardEvent<HTMLInputElement>) => {
    const text = e.clipboardData.getData('text');
    if (!text) return;
    e.preventDefault();
    setValue(text.trim());
    session.clearCompleteError();
    trySubmit(text);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      trySubmit(value);
    }
  };

  let feedback: ReactNode = null;
  if (session.completeError) {
    feedback = (
      <span className="text-danger-text">
        {completeErrorLabel(session.completeError)}
      </span>
    );
  } else if (parsed.kind === 'invalid') {
    feedback = <span className="text-warn-text">{parsed.reason}</span>;
  } else if (match === 'other_session') {
    feedback = (
      <span className="text-warn-text">
        {session.provider === 'gemini'
          ? 'This code is from a different or older sign-in. Open the sign-in page again and copy the new address.'
          : 'This code is from a different or older sign-in. Use the link above again and copy the new code.'}
      </span>
    );
  } else if (parsed.kind === 'code') {
    feedback = (
      <span className="text-traffic-success-text inline-flex items-center gap-1">
        <CheckCircle2 className="w-3.5 h-3.5" />
        {match === 'match'
          ? 'Code recognized for this sign-in'
          : 'Code recognized'}
      </span>
    );
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center gap-2">
        <Input
          ref={inputRef}
          aria-label="Authorization code"
          data-agent-secret
          aria-describedby={feedbackId}
          aria-invalid={invalid || undefined}
          className={cx(compact ? INPUT_SM_CLASS : INPUT_CLASS, 'font-mono')}
          value={value}
          disabled={disabled}
          spellCheck={false}
          autoComplete="off"
          placeholder={placeholder}
          onPaste={onPaste}
          onKeyDown={onKeyDown}
          onChange={(e) => {
            setValue(e.target.value);
            session.clearCompleteError();
          }}
        />
        <Button
          variant="primary"
          loading={session.completing}
          disabled={
            disabled || parsed.kind !== 'code' || match === 'other_session'
          }
          onClick={() => trySubmit(value)}
        >
          {session.completing ? 'Connecting…' : 'Connect'}
        </Button>
      </div>
      {/* Live region: validation and connection failures are announced, not
          just painted, since a rejected paste leaves focus where it was. */}
      <div
        id={feedbackId}
        role="status"
        aria-live="polite"
        className="min-h-4 text-caption"
      >
        {feedback}
      </div>
    </div>
  );
}

function completeErrorLabel(
  error: NonNullable<OAuthConnectSession['completeError']>,
): string {
  return error.metadataRequiresReconnect
    ? error.message
    : friendlyCompleteError(error.message);
}

export function friendlyCompleteError(message: string): string {
  if (/state_mismatch/i.test(message)) {
    return `This callback belongs to a different sign-in. Copy the address from the latest sign-in tab. ${message}`;
  }
  if (/expired|already used|restart/i.test(message)) {
    return `This sign-in expired or was already used. Get a new link and try again. ${message}`;
  }
  if (/invalid_grant|invalid code|authorization code/i.test(message)) {
    return `${message}. Sign in again for a fresh code.`;
  }
  return `Connection failed: ${message || 'Please try signing in again.'}`;
}

// ─── Account card ────────────────────────────────────────────────────────────
export function AccountCard({
  account,
  provider = 'anthropic',
  label,
  tone = 'neutral',
  className,
}: {
  account: AccountIdentity | null;
  provider?: OAuthProvider;
  label?: string;
  tone?: 'neutral' | 'ok' | 'danger';
  className?: string;
}) {
  const labelTone =
    tone === 'ok'
      ? 'text-traffic-success-text'
      : tone === 'danger'
        ? 'text-danger-text'
        : 'text-text-muted';
  const accountFallback =
    provider === 'anthropic'
      ? 'Claude account'
      : `${PROVIDER_LABELS[provider]} account`;
  const accountPrimary =
    account?.email ??
    account?.displayName ??
    account?.accountUuid ??
    account?.projectId ??
    'Connected account';
  const accountSubtitle =
    account &&
    [
      account.organizationName !== accountPrimary
        ? account.organizationName
        : null,
      account.teamName &&
      account.teamName !== accountPrimary &&
      account.teamName !== account.organizationName
        ? `Team: ${account.teamName}`
        : null,
      providerPlanLabel(provider, {
        plan: account.plan,
        plan_name: account.planName,
        organization_metadata: {
          organization_type: account.organizationType,
          rate_limit_tier: account.rateLimitTier,
        },
      }),
      account.projectId && account.projectId !== accountPrimary
        ? `Project: ${account.projectId}`
        : null,
      provider === 'openai' &&
      account.accountUuid &&
      account.accountUuid !== accountPrimary
        ? `Workspace: ${account.accountUuid}`
        : null,
    ]
      .filter(Boolean)
      .join(' · ');
  return (
    <div className={cx('well p-3', className)}>
      {label ? (
        <div className={cx('mb-1.5 text-label', labelTone)}>{label}</div>
      ) : null}
      {account ? (
        <div className="flex items-center gap-3 min-w-0">
          <div className="h-8 w-8 shrink-0 rounded-full bg-overlay-4 text-text flex items-center justify-center text-body-sm font-medium">
            {(account.displayName ?? account.email ?? '?')
              .slice(0, 1)
              .toUpperCase()}
          </div>
          <div className="min-w-0">
            <div className="text-body font-medium text-text wrap-anywhere">
              {accountPrimary}
            </div>
            <div className="text-body-sm text-text-faint wrap-anywhere">
              {accountSubtitle || accountFallback}
            </div>
          </div>
        </div>
      ) : (
        <div className="text-body-sm text-text-faint">
          No account connected yet
        </div>
      )}
    </div>
  );
}

/** Matches Anthropic's compact account-plan suggestion for every provider. */
export function oauthNameSuggestion(
  provider: OAuthProvider,
  draft: DraftCompleteResponse,
): string {
  if (provider === 'anthropic' && draft.suggested_name.trim()) {
    return draft.suggested_name.trim();
  }
  const organization = draft.organization_metadata?.organization_name?.trim();
  const email =
    draft.account_email?.trim() ??
    draft.organization_metadata?.account_email?.trim();
  const emailLocalPart = email?.split('@', 1)[0]?.trim();
  const plan = providerPlanLabel(provider, draft);
  if (provider === 'gemini') {
    return (
      [email, plan].filter(Boolean).join(' · ') || draft.suggested_name.trim()
    );
  }
  const parts = [
    plan,
    organization && !organization.endsWith("'s Organization")
      ? organization
      : null,
    emailLocalPart,
  ].filter((value): value is string => Boolean(value));
  return parts.join(' · ') || draft.suggested_name.trim() || 'OAuth Upstream';
}

// ─── Identity verdict ────────────────────────────────────────────────────────
export function IdentityVerdictNotice({
  outcome,
}: {
  outcome: ConnectOutcome;
}) {
  const providerName =
    outcome.provider === 'openai'
      ? 'ChatGPT'
      : outcome.provider === 'gemini'
        ? 'Google'
        : outcome.provider === 'xai'
          ? 'Grok'
          : 'Claude';
  if (outcome.verdict === 'same') {
    return (
      <div className="flex items-center gap-2 text-body-sm text-traffic-success-text">
        <ShieldCheck className="size-4" strokeWidth={1.75} />
        {outcome.provider === 'anthropic'
          ? 'Same account as before. Nothing else changed.'
          : `Same ${providerName} account as before. Nothing else changed.`}
      </div>
    );
  }
  if (outcome.verdict === 'different') {
    return (
      <Notice
        tone="danger"
        title={`A different ${providerName} account was connected`}
      >
        <div className="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-2">
          <AccountCard
            account={outcome.previousAccount}
            provider={outcome.provider}
            label="Before"
          />
          <AccountCard
            account={outcome.account}
            provider={outcome.provider}
            label="Now"
            tone="danger"
          />
        </div>
        <p className="mt-2">
          {outcome.provider === 'anthropic'
            ? 'Traffic for this upstream now bills the new account. If this was a mistake, sign out of Claude, sign in as the original account, and reconnect again.'
            : `Reconnect with the same ${providerName} account as the saved upstream.`}
        </p>
      </Notice>
    );
  }
  if (outcome.verdict === 'unknown') {
    return (
      <div className="text-body-sm text-text-muted">
        Connected. Account details are still loading. Check the Setup tab to
        confirm which account this is.
      </div>
    );
  }
  return null;
}

// ─── Token lifetime explainer ────────────────────────────────────────────────
// Calm, outcome-first copy: a fallback is still a working connection.
export function TokenLifetimeNote({ outcome }: { outcome: ConnectOutcome }) {
  if (outcome.provider === 'anthropic' && outcome.longLivedFallback) {
    return (
      <div
        data-testid="oauth-long-lived-fallback-notice"
        data-reason={outcome.fallbackReason ?? 'unknown'}
      >
        <Notice tone="warning" title="Connected, but not for a full year">
          {outcome.fallbackReason === 'scope_rejected'
            ? 'Claude will not grant a year-long connection for the scopes configured in oauth.anthropic.scopes, '
            : 'Claude did not grant a year-long connection for this account, '}
          so cc-lb keeps it alive by renewing it in the background. You may be
          asked to sign in again in about 30 days. When Claude reports when
          renewal ends, cc-lb reminds you beforehand; otherwise a reconnect
          notice appears if renewal stops working.
        </Notice>
      </div>
    );
  }
  if (outcome.mode === 'refreshing') {
    return (
      <div className="flex items-center gap-1.5 text-body-sm text-text-muted">
        <CheckCircle2
          aria-hidden="true"
          className="size-4 text-traffic-success-text"
          strokeWidth={1.75}
        />
        cc-lb renews this sign-in by itself.
      </div>
    );
  }
  if (outcome.provider === 'xai') return null;
  const days =
    outcome.grantedExpiresInSecs === null
      ? null
      : Math.round(outcome.grantedExpiresInSecs / 86_400);
  return (
    <div className="flex items-center gap-1.5 text-body-sm text-text-muted">
      <CheckCircle2
        aria-hidden="true"
        className="size-4 text-traffic-success-text"
        strokeWidth={1.75}
      />
      {days === null
        ? 'Long-lived sign-in. It needs no renewal until it expires.'
        : `Long-lived sign-in. You will not need to sign in again for about ${days} days.`}
    </div>
  );
}

/** Quiet text action: "Don't have a key?", "Use a custom endpoint". */
export const QUIET_LINK_CLASS =
  'w-fit rounded-xs text-left text-body-sm text-text-muted underline underline-offset-2 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 disabled:control-disabled max-lg:min-h-11';
/** Inline action inside notice or caption copy (link or button). */
export const ANCHOR_CLASS =
  'inline-flex w-fit items-center gap-1 text-accent-text underline underline-offset-2 hover:text-text touch-target';

/** A provider console page (Anthropic Console, Google Cloud), opened beside cc-lb. */
export function ConsoleLink({
  href,
  children,
}: {
  href: string;
  children: ReactNode;
}) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className={ANCHOR_CLASS}
    >
      {children}
      <ExternalLink className="size-3 shrink-0" strokeWidth={1.75} />
    </a>
  );
}

const WORKSPACE_LIST_WHY: Partial<Record<ApiKeyOrgCapability, string>> = {
  denied: "This key's account lacks the role to list workspaces.",
  error: "Anthropic didn't return the list. Re-check, or paste the ID.",
  not_applicable:
    'Workspace lists need api.anthropic.com. Paste the ID instead.',
};

/**
 * Manual workspace-ID help, shared by the connect dialog and the pane's
 * Access → Workspace: why there is no list, then where the ID lives. A
 * steady-state limit, so two quiet caption lines rather than a notice.
 */
export function WorkspaceIdHelp({ list }: { list: ApiKeyOrgCapability }) {
  const why = WORKSPACE_LIST_WHY[list];
  return (
    <div className="flex flex-col gap-0.5 text-caption text-text-faint">
      {why ? <span>{why}</span> : null}
      <span>
        <ConsoleLink href={CONSOLE_WORKSPACES_URL}>
          Open Workspaces in Console
        </ConsoleLink>{' '}
        and copy the <span className="font-mono">wrkspc_…</span> part of the
        URL.
      </span>
    </div>
  );
}

/**
 * The last row of a create step: a custom Base URL is a rare need, so the
 * field stays behind a quiet "Use a custom endpoint" link. It opens empty —
 * the Anthropic URL is never shown as a value — and "Use the default
 * endpoint" folds it away again. Focus follows the toggle.
 */
export function CustomEndpointDisclosure({
  open,
  value,
  busy,
  hint = 'Requests and key checks go here instead of Anthropic.',
  onOpen,
  onChange,
  onUseDefault,
}: {
  open: boolean;
  value: string;
  busy: boolean;
  hint?: string;
  /** Opening starts from an empty value. */
  onOpen: () => void;
  onChange: (value: string) => void;
  /** Back to Anthropic; the caller resets its value and closes. */
  onUseDefault: () => void;
}) {
  const fieldId = useId();
  /** Where focus goes after the toggle; consumed on mount. */
  const focusNext = useRef<'field' | 'trigger' | null>(null);

  if (!open) {
    return (
      <SdkButton
        type="button"
        ref={(el) => {
          if (el && focusNext.current === 'trigger') {
            focusNext.current = null;
            el.focus();
          }
        }}
        className={cx(QUIET_LINK_CLASS, 'mt-1')}
        aria-expanded={false}
        aria-controls={fieldId}
        disabled={busy}
        onClick={() => {
          focusNext.current = 'field';
          onOpen();
        }}
      >
        Use a custom endpoint
      </SdkButton>
    );
  }
  return (
    <div className="mt-1 flex flex-col gap-1.5">
      <Field label="Base URL" hint={hint}>
        <Input
          id={fieldId}
          ref={(el) => {
            if (el && focusNext.current === 'field') {
              focusNext.current = null;
              el.focus();
            }
          }}
          className={cx(
            INPUT_CLASS,
            'disabled:cursor-not-allowed disabled:border-subtle disabled:text-text-faint',
          )}
          value={value}
          placeholder="https://proxy.example.com"
          spellCheck={false}
          disabled={busy}
          onChange={(e) => onChange(e.target.value)}
        />
      </Field>
      <SdkButton
        type="button"
        className={QUIET_LINK_CLASS}
        // The fold side of the same disclosure: it controls the open field.
        aria-expanded={true}
        aria-controls={fieldId}
        disabled={busy}
        onClick={() => {
          focusNext.current = 'trigger';
          onUseDefault();
        }}
      >
        Use the default endpoint
      </SdkButton>
    </div>
  );
}

// ─── Step chrome ─────────────────────────────────────────────────────────────
// Choices, step headings, the closing summary and the dialog every connect
// path uses.
export function SuccessHeader({
  title,
  subtitle,
}: {
  title: string;
  subtitle: string;
}) {
  return (
    <div>
      <h3
        data-step-title=""
        tabIndex={-1}
        className="flex items-center gap-2 rounded-xs text-title-section text-text outline-none focus-visible:outline-2"
      >
        <CheckCircle2
          aria-hidden="true"
          className="size-4 shrink-0 text-traffic-success-text"
          strokeWidth={1.75}
        />
        {title}
      </h3>
      <p className="mt-1 max-w-[65ch] text-body text-text-muted">{subtitle}</p>
    </div>
  );
}

/** Radio card; render inside a `RadioGroup`. */
export function KindOption({
  value,
  selected,
  icon,
  title,
  badge,
  description,
  onActivate,
}: {
  value: string;
  selected: boolean;
  icon: ReactNode;
  title: string;
  badge?: string;
  description: string;
  onActivate: () => void;
}) {
  return (
    <label
      onDoubleClick={onActivate}
      className={cx(
        '-mx-3 flex min-h-13 cursor-pointer items-start gap-3 rounded-sm px-3 py-2.5 transition-colors',
        selected ? 'bg-raise' : 'hover:bg-hover-bg',
      )}
    >
      <span className="mt-0.5 flex size-5 shrink-0 items-center justify-center text-text-muted">
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="text-body font-medium text-text">{title}</span>
          {badge ? <Badge tone="accent">{badge}</Badge> : null}
        </span>
        <span className="mt-0.5 block text-body-sm text-text-muted">
          {description}
        </span>
      </span>
      <Radio
        value={value}
        onKeyDown={(event) => {
          // Space selects this option; Enter must not submit the wizard.
          if (event.key === 'Enter') event.preventDefault();
        }}
        className="mt-1 flex h-4 w-4 shrink-0 items-center justify-center rounded-full border border-subtle-strong bg-bg transition-colors data-[checked]:border-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
      >
        <RadioIndicator className="h-2 w-2 rounded-full bg-accent" />
      </Radio>
    </label>
  );
}

/** One choice per line; choosing it moves on, so there is no Continue. */
export function ChoiceList({
  legend,
  children,
}: {
  legend: string;
  children: ReactNode;
}) {
  return (
    <fieldset className="min-w-0 divide-y divide-border-row border-y border-border-row">
      <legend className="sr-only">{legend}</legend>
      {children}
    </fieldset>
  );
}

function ChoiceText({
  title,
  badge,
  description,
}: {
  title: string;
  badge?: string;
  description?: ReactNode;
}) {
  return (
    <span className="min-w-0 flex-1">
      <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="text-body font-medium">{title}</span>
        {badge ? <Badge>{badge}</Badge> : null}
      </span>
      {description ? (
        <span className="mt-0.5 block text-body-sm text-text-muted">
          {description}
        </span>
      ) : null}
    </span>
  );
}

const CHOICE_ICON_CLASS =
  'flex size-5 shrink-0 items-center justify-center text-text-muted';

export function ChoiceRow({
  icon,
  title,
  badge,
  description,
  onClick,
}: {
  icon: ReactNode;
  title: string;
  badge?: string;
  description?: string;
  onClick: () => void;
}) {
  return (
    // The line belongs to the wrapper, so the hover fill can reach past it.
    <div>
      <SdkButton
        type="button"
        onClick={onClick}
        className="group -mx-3 flex min-h-14 w-[calc(100%+1.5rem)] items-center gap-3 rounded-sm px-3 py-2.5 text-left text-text transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
      >
        <span aria-hidden="true" className={CHOICE_ICON_CLASS}>
          {icon}
        </span>
        <ChoiceText title={title} badge={badge} description={description} />
        <ChevronRight
          className="size-4 shrink-0 text-text-faint transition-colors group-hover:text-text"
          strokeWidth={1.75}
          aria-hidden="true"
        />
      </SdkButton>
    </div>
  );
}

/** Workload identity needs identities from the server's own configuration. */
export function UnavailableWifChoice({ icon }: { icon: ReactNode }) {
  return (
    <div className="flex min-h-14 flex-wrap items-center gap-x-3 gap-y-1 py-2.5 text-text-muted">
      <span aria-hidden="true" className={CHOICE_ICON_CLASS}>
        {icon}
      </span>
      <ChoiceText
        title="Workload identity"
        badge="Not configured"
        description="Keyless sign-in from your cluster or CI. Add an identity to the server settings first."
      />
      <Link
        to="/settings"
        search={{ category: undefined, field: undefined, q: undefined }}
        hash="workload-identities"
        className={cx(
          ANCHOR_CLASS,
          'text-body-sm max-sm:basis-full max-sm:pl-8',
        )}
      >
        Open workload identities
      </Link>
    </div>
  );
}

export function StepHeading({
  title,
  subtitle,
}: {
  title: string;
  subtitle?: ReactNode;
}) {
  return (
    <div>
      <h3
        data-step-title=""
        tabIndex={-1}
        className="rounded-xs text-title-section text-text outline-none focus-visible:outline-2"
      >
        {title}
      </h3>
      {subtitle ? (
        <p className="mt-1 max-w-[65ch] text-body text-text-muted">
          {subtitle}
        </p>
      ) : null}
    </div>
  );
}

/** What was checked or will be saved, as label and value lines. */
export function WizardFacts({
  items,
}: {
  items: readonly { label: string; value: ReactNode; note?: ReactNode }[];
}) {
  return (
    <dl className="divide-y divide-border-row border-y border-border-row">
      {items.map((item) => (
        <div
          key={item.label}
          className="grid gap-x-6 gap-y-0.5 py-2.5 sm:grid-cols-[10rem_minmax(0,1fr)]"
        >
          <dt className="text-body text-text-muted">{item.label}</dt>
          <dd className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5 text-body font-medium text-text wrap-anywhere">
            {item.value}
            {item.note ? (
              <span className="text-body-sm text-text-faint">{item.note}</span>
            ) : null}
          </dd>
        </div>
      ))}
    </dl>
  );
}

/** What saving does, said on the last step before the button is pressed. */
export function NextNote({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <section className="max-w-[65ch] border-t border-subtle pt-4">
      <h4 className="text-label text-text">{title}</h4>
      <p className="mt-1 text-body-sm text-text-muted">{children}</p>
    </section>
  );
}

export function AddedNote() {
  return (
    <NextNote title="After you add it">
      It is turned on right away and starts taking requests. Principals limited
      to chosen upstreams do not use it until you add it to their policy.
    </NextNote>
  );
}

export type WizardStep = { title: string };

/**
 * The dialog of every connect path: numbered progress on top, a step as tall
 * as its content, an optional status line pinned above the actions. A step
 * change moves focus to the step's title unless one of its fields took it.
 */
export function WizardDialog({
  title,
  description,
  steps,
  activeIndex,
  stepKey,
  status,
  footer,
  busy,
  onClose,
  children,
}: {
  title: string;
  description?: ReactNode;
  steps: readonly WizardStep[];
  activeIndex: number;
  stepKey: string | number;
  status?: ReactNode;
  footer: ReactNode;
  busy: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  const contentRef = useRef<HTMLDivElement>(null);
  const shownStep = useRef(stepKey);
  useEffect(() => {
    if (shownStep.current === stepKey) return;
    shownStep.current = stepKey;
    const content = contentRef.current;
    if (!content || content.contains(document.activeElement)) return;
    content.querySelector<HTMLElement>('[data-step-title]')?.focus();
  }, [stepKey]);
  const items: StepListItem[] = steps.map((step) => ({
    id: step.title,
    label: step.title,
  }));
  return (
    <Modal
      open
      onOpenChange={(next) => {
        if (!next && !busy) onClose();
      }}
      title={title}
      description={description}
      size="lg"
      scrollResetKey={stepKey}
      preventDismiss={busy}
      footer={
        <div className="flex w-full min-w-0 flex-col gap-3">
          {status ? (
            <div
              data-slot="wizard-status-slot"
              className="max-h-[30dvh] overflow-y-auto"
            >
              {status}
            </div>
          ) : null}
          <div className="flex flex-wrap items-center justify-end gap-2">
            {footer}
          </div>
        </div>
      }
    >
      {items.length > 1 ? (
        <StepList
          steps={items}
          current={items[activeIndex]?.id ?? ''}
          className="mb-5 border-b border-subtle pb-3"
        />
      ) : null}
      <div
        ref={contentRef}
        data-slot="wizard-step-body"
        className="min-w-0 md:min-h-60"
      >
        {children}
      </div>
    </Modal>
  );
}
