// Presentational building blocks shared by every connect path (Claude sign-in
// and API key), so the paths differ in choreography, not in how a single
// concept is rendered.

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
import {
  Badge,
  Button,
  buttonClassName,
  cx,
  Field,
  INPUT_CLASS,
  INPUT_SM_CLASS,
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
    <div className="flex flex-col gap-3">
      <SignInLink
        session={{ ...session, authorizeUrl: session.verificationUrl }}
        label={label}
        size="lg"
        className="w-full sm:w-auto"
      />
      <div className="flex flex-col gap-1.5">
        <span className="text-label text-text-muted">Your one-time code</span>
        <div className="flex items-center gap-2">
          <code
            data-agent-secret
            className="min-w-0 flex-1 rounded-sm border border-subtle bg-bg px-3 py-2 text-center font-mono text-lg tracking-[0.12em] text-text"
          >
            {session.userCode}
          </code>
          <Button
            type="button"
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
          className="w-fit text-caption text-text-faint underline underline-offset-2 hover:text-text max-md:min-h-10"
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
    <div className="flex flex-col gap-3">
      <SignInLink
        session={session}
        label={
          session.provider === 'gemini'
            ? 'Sign in with Google'
            : 'Sign in with ChatGPT'
        }
        size="lg"
        className="w-full sm:w-auto"
        onOpened={onOpened}
      />
      <p className="text-body-sm text-text-muted">
        After you approve, the tab lands on a page that won&apos;t load (
        {session.provider === 'gemini' ? 'localhost:51121' : 'localhost:1455'}).
        Copy the full address from that tab&apos;s address bar and paste it
        here.
      </p>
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
      className="inline-flex items-center gap-1 text-caption text-text-faint underline underline-offset-2 hover:text-text max-md:min-h-10"
      onClick={() => {
        void copyText(authorizeUrl).then((ok) => {
          if (ok) setCopied(true);
          else
            toast.error(
              'Could not copy — right-click “Sign in with Claude” and copy the link.',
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
          size={compact ? 'md' : 'lg'}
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
            <div className="text-body-sm text-text truncate">
              {accountPrimary}
            </div>
            <div
              className={cx(
                'text-caption text-text-faint',
                account.plan || account.projectId ? 'break-all' : 'truncate',
              )}
            >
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
          : outcome.provider === 'muse'
            ? 'Meta'
            : 'Claude';
  if (outcome.verdict === 'same') {
    return (
      <div className="flex items-center gap-2 text-body-sm text-traffic-success-text">
        <ShieldCheck className="size-4" strokeWidth={1.75} />
        {outcome.provider === 'anthropic'
          ? 'Same account as before — nothing else changed.'
          : `Same ${providerName} account as before — nothing else changed.`}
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
        Connected. Account details are still loading — check the Subscription
        card to confirm which account this is.
      </div>
    );
  }
  return null;
}

// ─── Token lifetime explainer ────────────────────────────────────────────────
// Calm, outcome-first copy: a fallback is still a working connection.
export function TokenLifetimeNote({ outcome }: { outcome: ConnectOutcome }) {
  // Meta reports no sign-in lifetime and offers no renewal, so nothing is
  // promised; a revoked sign-in surfaces as a reconnect notice.
  if (outcome.provider === 'muse') return null;
  if (outcome.provider === 'anthropic' && outcome.longLivedFallback) {
    return (
      <div
        data-testid="oauth-long-lived-fallback-notice"
        data-reason={outcome.fallbackReason ?? 'unknown'}
      >
        <Notice tone="warning" title="Connected — renews automatically">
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
      <div className="text-caption text-text-faint flex items-center gap-1.5">
        <CheckCircle2 className="size-3.5 text-ok" strokeWidth={1.75} />
        Refreshing connection — renews automatically.
      </div>
    );
  }
  if (outcome.provider === 'xai') return null;
  const days =
    outcome.grantedExpiresInSecs === null
      ? null
      : Math.round(outcome.grantedExpiresInSecs / 86_400);
  return (
    <div className="text-caption text-text-faint flex items-center gap-1.5">
      <CheckCircle2 className="size-3.5 text-ok" strokeWidth={1.75} />
      {days === null
        ? 'Long-lived connection — it needs no renewal until it expires.'
        : `Long-lived connection — no sign-in needed for about ${days} days.`}
    </div>
  );
}

/** Quiet text action: "Don't have a key?", "Use a custom endpoint". */
export const QUIET_LINK_CLASS =
  'w-fit text-caption text-text-faint underline underline-offset-2 hover:text-text disabled:control-disabled max-md:min-h-10';
/** Inline action inside notice or caption copy (link or button). */
export const ANCHOR_CLASS =
  'inline-flex w-fit items-center gap-1 text-accent-text underline underline-offset-2 hover:text-text';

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
  error: "Anthropic didn't return the list — Re-check, or paste the ID.",
  not_applicable: 'Workspace lists need api.anthropic.com — paste the ID.',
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
        → copy the <span className="font-mono text-data">wrkspc_…</span> in the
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
// Radio cards, step headings and the success header every connect path uses.
export function SuccessHeader({
  title,
  subtitle,
}: {
  title: string;
  subtitle: string;
}) {
  return (
    <div className="flex items-center gap-2.5">
      <CheckCircle2 className="w-5 h-5 shrink-0 text-ok" strokeWidth={1.75} />
      <div>
        <h3 className="text-title-card text-text">{title}</h3>
        <p className="text-body-sm text-text-muted">{subtitle}</p>
      </div>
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
        'flex items-start gap-3 p-3 rounded-sm border cursor-pointer transition-colors',
        selected
          ? 'border-accent bg-overlay-2'
          : 'border-subtle hover:bg-overlay-2',
      )}
    >
      <span
        className={cx(
          'flex h-8 w-8 shrink-0 items-center justify-center rounded-full transition-colors',
          selected
            ? 'bg-accent-dim text-accent-text'
            : 'bg-overlay-3 text-text-muted',
        )}
      >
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

/** Single-click navigation card for immediate selection without a Continue button. */
export function ChoiceCard({
  selected = false,
  icon,
  title,
  badge,
  badgeTone = 'accent',
  description,
  onClick,
}: {
  selected?: boolean;
  icon: ReactNode;
  title: string;
  badge?: string;
  badgeTone?: 'accent' | 'neutral' | 'warn';
  description?: string;
  onClick: () => void;
}) {
  return (
    <SdkButton
      type="button"
      onClick={onClick}
      className={cx(
        'flex min-h-10 w-full items-center gap-3 rounded-sm border px-3 py-2.5 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent',
        selected
          ? 'border-accent bg-overlay-2 text-text'
          : 'border-subtle text-text hover:bg-overlay-2',
      )}
    >
      <span
        className={cx(
          'flex h-8 w-8 shrink-0 items-center justify-center rounded-full transition-colors',
          selected
            ? 'bg-accent-dim text-accent-text'
            : 'bg-overlay-3 text-text-muted',
        )}
      >
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
          <span className="text-body font-medium text-text">{title}</span>
          {badge ? <Badge tone={badgeTone}>{badge}</Badge> : null}
        </span>
        {description ? (
          <span className="mt-0.5 block text-body-sm text-text-muted">
            {description}
          </span>
        ) : null}
      </span>
      <ChevronRight
        className="size-4 shrink-0 text-text-faint"
        aria-hidden="true"
      />
    </SdkButton>
  );
}

export function StepHeading({
  title,
  subtitle,
}: {
  title: string;
  subtitle?: string;
}) {
  return (
    <div>
      <h3 className="text-title-card text-text">{title}</h3>
      {subtitle ? (
        <p className="mt-1 text-body-sm text-text-muted">{subtitle}</p>
      ) : null}
    </div>
  );
}

export function StepRail({
  steps,
  activeIndex,
}: {
  steps: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
}) {
  return (
    <ol aria-label="Steps" className="flex flex-col">
      {steps.map((s, index) => {
        const done = index < activeIndex;
        const active = index === activeIndex;
        return (
          <li
            key={s.title}
            className="relative mt-4 first:mt-0"
            aria-current={active ? 'step' : undefined}
          >
            {index < steps.length - 1 ? (
              <span
                aria-hidden="true"
                className={cx(
                  'absolute left-[9px] top-5 -bottom-4 w-px',
                  done ? 'bg-ok/50' : 'bg-overlay-4',
                )}
              />
            ) : null}
            {/* Current place, like nav's aria-current fill: no hover response. */}
            <div
              className={cx(
                'relative flex items-start gap-3 -ml-1.5 rounded-sm px-1.5 py-1.5 transition-colors duration-150',
                active && 'bg-selected',
              )}
            >
              {active ? (
                <span
                  aria-hidden="true"
                  className="flash-in pointer-events-none absolute inset-0 rounded-sm"
                />
              ) : null}
              <span
                className={cx(
                  'relative flex h-5 w-5 shrink-0 items-center justify-center rounded-full border bg-bg text-caption font-medium tabular-nums',
                  done
                    ? 'border-ok/50 bg-ok/15 text-traffic-success-text'
                    : active
                      ? 'border-text bg-text text-bg'
                      : 'border-subtle-strong text-text-faint',
                )}
              >
                {done ? (
                  <Check className="w-3 h-3" strokeWidth={1.75} />
                ) : (
                  index + 1
                )}
              </span>
              <span className="relative min-w-0">
                <span
                  className={cx(
                    'block text-label leading-5',
                    active
                      ? 'text-text'
                      : done
                        ? 'text-text-muted'
                        : 'text-text-faint',
                  )}
                >
                  {s.title}
                  <span className="sr-only">
                    {done ? ' (done)' : active ? ' (current)' : ' (upcoming)'}
                  </span>
                </span>
                <span className="block text-caption text-text-faint">
                  {s.hint}
                </span>
              </span>
            </div>
          </li>
        );
      })}
    </ol>
  );
}

/** Narrow screens hide the rail: name the step, announced on change. */
export function MobileStepLine({
  steps,
  activeIndex,
}: {
  steps: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
}) {
  return (
    <div className="text-caption" aria-live="polite" aria-atomic="true">
      <span className="text-text-muted">
        Step {activeIndex + 1} of {steps.length}
      </span>{' '}
      ·{' '}
      <span
        key={steps[activeIndex]?.title ?? activeIndex}
        className="flash-text-active text-text"
      >
        {steps[activeIndex]?.title}
      </span>
    </div>
  );
}

/** Fixed-chrome split layout for multi-step wizard dialogs (`Modal layout="wizard"`). */
export function WizardBody({
  steps,
  activeIndex,
  stepKey,
  statusSlot,
  hideRail = false,
  children,
}: {
  steps: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  stepKey: string | number;
  /** Optional status strip pinned above the desktop footer (0px when omitted). */
  statusSlot?: ReactNode;
  /** Hide the left step rail for single-step views so the body uses full width. */
  hideRail?: boolean;
  children: ReactNode;
}) {
  const paneRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    void stepKey;
    if (paneRef.current) paneRef.current.scrollTop = 0;
  }, [stepKey]);

  return (
    <>
      {hideRail ? null : (
        <div
          data-slot="wizard-rail"
          className="hidden md:flex md:flex-col w-44 shrink-0 border-r border-subtle p-4 overflow-y-auto"
        >
          <StepRail steps={steps} activeIndex={activeIndex} />
        </div>
      )}
      <div className="min-w-0 min-h-0 flex-1 flex flex-col">
        {hideRail ? null : (
          <div className="md:hidden shrink-0 border-b border-subtle px-4 py-2.5">
            <MobileStepLine steps={steps} activeIndex={activeIndex} />
          </div>
        )}
        <div
          ref={paneRef}
          data-slot="wizard-step-body"
          className="min-w-0 flex-1 overflow-y-auto p-4"
        >
          <div key={stepKey} className="flash-text-active min-w-0">
            {children}
          </div>
        </div>
        {statusSlot ? (
          <div
            data-slot="wizard-status-slot"
            className="shrink-0 max-h-36 md:max-h-64 overflow-y-auto border-t border-subtle bg-bg-sub px-4 py-2.5"
          >
            {statusSlot}
          </div>
        ) : null}
      </div>
    </>
  );
}
