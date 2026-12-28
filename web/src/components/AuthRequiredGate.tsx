import { Field, FieldError, FieldLabel } from '@ui-sdk/react/field';
import { Input } from '@ui-sdk/react/input';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  AUTH_REQUIRED_EVENT,
  type AuthRequiredEventDetail,
  type AuthSession,
  getAuthSession,
  getUnauthorizedAuthMode,
} from '../lib/api';
import {
  AUTH_TOKEN_KEY,
  clearAdminToken,
  getAdminToken,
  setAdminToken,
} from '../lib/auth';
import { AuthSessionProvider } from '../lib/authSession';
import { qk } from '../lib/queries';
import { queryClient } from '../lib/queryClient';
import {
  clearViewAsRoleId,
  getViewAsRoleId,
  notifyViewAsRoleChanged,
  setViewAsRoleId,
} from '../lib/viewAsRole';
import { BrandMark } from './layout/BrandMark';
import { ADMIN_TOKEN_DOCS } from './layout/glossary';
import { PageHeading } from './layout/PageHeading';
import { forgetSettingsDraft } from './settings-config/draftState';
import { Button, cx, INPUT_CLASS, Spinner } from './ui/primitives';

/** Phones: the one action spans the column. */
const GATE_ACTION_CLASS = 'max-sm:w-full';

type SessionState =
  | { status: 'loading' }
  | { status: 'authenticated'; session: AuthSession }
  /** `storedTokenRejected`: a saved token existed and the server refused it. */
  | { status: 'required'; storedTokenRejected: boolean }
  | { status: 'external_required' }
  /** The server knows this person, but an access administrator disabled them. */
  | { status: 'disabled' }
  | { status: 'error' };

/** Signed-out states that only an action elsewhere can change. */
const GATE_COPY: Record<
  'disabled' | 'error' | 'external_required',
  { title: string; message: string; action: string }
> = {
  disabled: {
    title: 'Admin access disabled',
    message: 'Ask an administrator to turn it on.',
    action: 'Check again',
  },
  error: {
    title: 'Unable to verify admin session',
    message: 'Check that cc-lb is running, then try again.',
    action: 'Retry',
  },
  external_required: {
    title: 'External authentication required',
    message: 'Sign in with your identity provider, then try again.',
    action: 'Retry',
  },
};

function oauthCacheScope({
  authority,
  subject,
  kind,
  mode,
  permissions,
  view_as,
}: AuthSession) {
  const enforced = mode === 'enforce' || view_as != null;
  return JSON.stringify([
    authority,
    subject,
    kind,
    view_as?.role_id ?? null,
    !enforced || permissions.includes('upstreams:read'),
    !enforced || permissions.includes('upstreams:read_account'),
  ]);
}

/** One signed-in person; what they typed must not outlive their session. */
function personOf({ authority, subject, kind }: AuthSession): string {
  return JSON.stringify([authority, subject, kind]);
}

function evictOAuthQueries() {
  queryClient.removeQueries({ queryKey: qk.upstreams, exact: true });
  queryClient.removeQueries({ queryKey: qk.upstreamOauthStatuses });
  queryClient.removeQueries({ queryKey: qk.upstreamSubscriptionMetadataAll });
}

function evictProtectedQueries() {
  queryClient.removeQueries({
    predicate: (query) => query.queryKey[0] !== 'health',
  });
}

function effectiveEventDetailAllowed(session: AuthSession): boolean {
  const enforced = session.mode === 'enforce' || session.view_as != null;
  return !enforced || session.permissions.includes('request_events:get');
}

export function AuthRequiredGate({ children }: { children: ReactNode }) {
  const [sessionState, setSessionState] = useState<SessionState>({
    status: 'loading',
  });
  const [value, setValue] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [tokenError, setTokenError] = useState<string>();
  const tokenInputRef = useRef<HTMLInputElement>(null);
  const requestSequence = useRef(0);
  const previousOAuthScope = useRef<string | null>(null);
  const previousViewAsRole = useRef<string | null | undefined>(undefined);
  const previousEventDetailAllowed = useRef<boolean | null>(null);
  const previousPerson = useRef<string | null>(null);
  const endOAuthSession = useCallback(() => {
    if (previousOAuthScope.current == null) return;
    forgetSettingsDraft();
    previousPerson.current = null;
    evictOAuthQueries();
    queryClient.removeQueries({ queryKey: ['request-event-detail'] });
    previousOAuthScope.current = null;
    previousViewAsRole.current = undefined;
    previousEventDetailAllowed.current = null;
  }, []);

  const showRequired = useCallback((storedTokenRejected: boolean) => {
    setSessionState({ status: 'required', storedTokenRejected });
    if (storedTokenRejected) {
      setValue('');
      setTokenError('Saved token no longer works');
    }
  }, []);

  const loadSession = useCallback(
    async (
      showLoading: boolean,
      tokenSource: 'stored' | 'submitted' = 'stored',
    ): Promise<SessionState['status']> => {
      const requestId = ++requestSequence.current;
      let sentStoredToken = Boolean(getAdminToken());
      let retriedWithoutToken = false;
      let retriedWithoutViewAs = false;
      if (showLoading) {
        endOAuthSession();
        setSessionState({ status: 'loading' });
      }

      for (;;) {
        try {
          const session = await getAuthSession();
          if (requestId !== requestSequence.current) return 'loading';
          const scope = oauthCacheScope(session);
          const person = personOf(session);
          if (
            previousPerson.current !== null &&
            previousPerson.current !== person
          )
            forgetSettingsDraft();
          previousPerson.current = person;
          const nextViewAs = session.view_as?.role_id ?? null;
          const nextEventDetail = effectiveEventDetailAllowed(session);
          if (
            previousViewAsRole.current !== undefined &&
            previousViewAsRole.current !== nextViewAs
          ) {
            evictProtectedQueries();
          } else {
            if (previousOAuthScope.current !== scope) evictOAuthQueries();
            if (
              previousEventDetailAllowed.current === true &&
              !nextEventDetail
            ) {
              queryClient.removeQueries({ queryKey: ['request-event-detail'] });
              notifyViewAsRoleChanged();
            }
          }
          previousOAuthScope.current = scope;
          previousViewAsRole.current = nextViewAs;
          previousEventDetailAllowed.current = nextEventDetail;
          setSessionState({ status: 'authenticated', session });
          return 'authenticated';
        } catch (error) {
          if (requestId !== requestSequence.current) return 'loading';
          if (
            error instanceof ApiError &&
            !retriedWithoutViewAs &&
            getViewAsRoleId() !== null &&
            ((error.status === 404 && error.code === 'rbac_not_found') ||
              (error.status === 403 && error.code === 'forbidden') ||
              (error.status === 400 && error.code === 'invalid_view_as_role'))
          ) {
            clearViewAsRoleId();
            evictProtectedQueries();
            retriedWithoutViewAs = true;
            toast.warning(
              'Exited role view because the selected role is no longer available.',
            );
            continue;
          }
          endOAuthSession();
          if (error instanceof ApiError && error.status === 401) {
            const authMode = getUnauthorizedAuthMode(error);
            if (
              authMode === 'external' &&
              sentStoredToken &&
              !retriedWithoutToken
            ) {
              clearAdminToken();
              sentStoredToken = false;
              retriedWithoutToken = true;
              continue;
            }

            clearAdminToken();
            if (authMode === 'static_token') {
              showRequired(sentStoredToken && tokenSource === 'stored');
              return 'required';
            }
            if (authMode === 'external') {
              setSessionState({ status: 'external_required' });
              return 'external_required';
            }
          }
          if (
            error instanceof ApiError &&
            error.status === 403 &&
            error.code === 'actor_disabled'
          ) {
            clearViewAsRoleId();
            setSessionState({ status: 'disabled' });
            return 'disabled';
          }
          setSessionState({ status: 'error' });
          return 'error';
        }
      }
    },
    [endOAuthSession, showRequired],
  );

  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === AUTH_TOKEN_KEY || event.key === null) {
        void loadSession(true);
      }
    };
    const onAuthRequired = (event: Event) => {
      const detail = (event as CustomEvent<AuthRequiredEventDetail>).detail;
      requestSequence.current += 1;
      endOAuthSession();
      clearAdminToken();
      if (detail?.authMode === 'external') {
        if (detail.hadToken) {
          void loadSession(true);
        } else {
          setSessionState({ status: 'external_required' });
        }
        return;
      }
      if (detail?.authMode === 'static_token') {
        showRequired(detail.hadToken);
        return;
      }
      setSessionState({ status: 'error' });
    };

    const onFocus = () => {
      if (previousOAuthScope.current != null) {
        void loadSession(false);
      }
    };

    window.addEventListener('storage', onStorage);
    window.addEventListener(AUTH_REQUIRED_EVENT, onAuthRequired);
    window.addEventListener('focus', onFocus);
    void loadSession(true);

    return () => {
      requestSequence.current += 1;
      window.removeEventListener('storage', onStorage);
      window.removeEventListener(AUTH_REQUIRED_EVENT, onAuthRequired);
      window.removeEventListener('focus', onFocus);
    };
  }, [endOAuthSession, loadSession, showRequired]);

  const refreshSession = useCallback(async () => {
    await loadSession(false);
  }, [loadSession]);

  const setViewAsRole = useCallback(
    async (roleId: string | null) => {
      setViewAsRoleId(roleId);
      const status = await loadSession(false);
      if (status === 'authenticated') {
        await queryClient.resetQueries({
          predicate: (query) => query.queryKey[0] !== 'health',
        });
      }
    },
    [loadSession],
  );

  if (sessionState.status === 'authenticated') {
    return (
      <AuthSessionProvider
        // Another person starts with fresh pages, not with half-filled forms.
        key={personOf(sessionState.session)}
        session={sessionState.session}
        refreshSession={refreshSession}
        setViewAsRole={setViewAsRole}
      >
        {children}
      </AuthSessionProvider>
    );
  }

  if (sessionState.status === 'loading') {
    return (
      <GateFrame>
        <p
          className="mt-6 flex items-center gap-3 text-body text-text-muted"
          role="status"
        >
          <Spinner />
          Checking your session…
        </p>
      </GateFrame>
    );
  }

  if (sessionState.status !== 'required') {
    const { title, message, action } = GATE_COPY[sessionState.status];
    return (
      <GateFrame title={title} message={message}>
        <Button
          variant="primary"
          className={GATE_ACTION_CLASS}
          onClick={() => void loadSession(true)}
        >
          {action}
        </Button>
      </GateFrame>
    );
  }

  function showTokenError(message: string) {
    setTokenError(message);
    tokenInputRef.current?.focus();
    tokenInputRef.current?.select();
  }

  async function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    // A field error blocks submission until the token changes.
    if (tokenError) {
      showTokenError(tokenError);
      return;
    }

    const trimmed = value.trim();
    if (!trimmed) {
      showTokenError('Token cannot be empty');
      return;
    }

    setSubmitting(true);
    try {
      setAdminToken(trimmed);
      const result = await loadSession(false, 'submitted');
      if (result === 'authenticated') {
        setValue('');
      } else if (result === 'required' || result === 'loading') {
        showTokenError('Admin token was rejected');
      }
    } finally {
      setSubmitting(false);
    }
  }

  const rejected = sessionState.storedTokenRejected;
  return (
    <GateFrame
      title={
        rejected ? 'Saved admin token was rejected' : 'Admin token required'
      }
      message={
        rejected
          ? 'It may have been rotated, so paste the current one.'
          : 'Paste the admin token set when cc-lb was deployed.'
      }
    >
      <form className="flex flex-col gap-5" noValidate onSubmit={handleSubmit}>
        <Field
          className="flex flex-col gap-1.5"
          invalid={tokenError ? true : undefined}
          name="token"
        >
          <FieldLabel className="text-label text-text-muted">
            Bearer token
          </FieldLabel>
          <Input
            autoComplete="current-password"
            autoFocus
            className={cx(INPUT_CLASS, 'font-mono max-lg:h-11')}
            onChange={(event) => {
              setValue(event.target.value);
              setTokenError(undefined);
            }}
            ref={tokenInputRef}
            spellCheck={false}
            type="password"
            value={value}
          />
          {tokenError && (
            <FieldError className="text-body-sm text-danger-text" match>
              {tokenError}
            </FieldError>
          )}
        </Field>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
          <Button
            disabled={submitting || !value.trim()}
            loading={submitting}
            className={GATE_ACTION_CLASS}
            type="submit"
            variant="primary"
          >
            Sign in
          </Button>
          <a
            href={ADMIN_TOKEN_DOCS}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex min-h-11 items-center rounded-xs text-body text-accent-text underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8"
          >
            Where do I find it?
            <span className="sr-only"> (opens in a new tab)</span>
          </a>
        </div>
      </form>
    </GateFrame>
  );
}

/** Signed-out screen: the gate mark, one sentence and one action, no box. */
function GateFrame({
  title,
  message,
  children,
}: {
  title?: string;
  message?: string;
  children: ReactNode;
}) {
  return (
    <main className="flex min-h-dvh w-full items-center justify-center bg-bg px-6 py-10 text-text">
      <div className="w-full max-w-sm">
        <div className="flex items-center gap-3">
          <BrandMark size={32} />
          <span className="text-title-section text-text">cc-lb admin</span>
        </div>
        {title ? (
          <PageHeading className="mt-8 text-balance">{title}</PageHeading>
        ) : null}
        {message ? (
          <p className="mb-6 mt-2 text-body text-text-muted">{message}</p>
        ) : null}
        {children}
      </div>
    </main>
  );
}
