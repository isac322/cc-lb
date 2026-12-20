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
import { BrandMark } from './layout/Sidebar';
import { Button, cx, INPUT_CLASS, Spinner } from './ui/primitives';

/**
 * The signed-out panel: a flat card from `sm`; phones drop the frame and its
 * padding so the copy and the token field use the full width.
 */
const GATE_PANEL_CLASS = 'rounded-md sm:glass sm:p-6';

/** Phones: the one action spans the panel width. */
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
  const endOAuthSession = useCallback(() => {
    if (previousOAuthScope.current == null) return;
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
      <AuthGateFrame>
        <div
          aria-label="Checking admin session"
          className={cx(
            GATE_PANEL_CLASS,
            'flex items-center gap-3 text-body text-text-muted',
          )}
          role="status"
        >
          <Spinner />
          Checking admin session…
        </div>
      </AuthGateFrame>
    );
  }

  if (sessionState.status === 'disabled') {
    return (
      <AuthGateFrame>
        <div className={GATE_PANEL_CLASS}>
          <h1 className="text-title-section text-text">
            Admin access disabled
          </h1>
          <p className="mt-1.5 text-body text-text-muted">
            An access administrator disabled admin access for this account. Ask
            them to enable it, then reload this page.
          </p>
        </div>
      </AuthGateFrame>
    );
  }

  if (sessionState.status === 'error') {
    return (
      <AuthGateFrame>
        <div className={GATE_PANEL_CLASS}>
          <h1 className="text-title-section text-text">
            Unable to verify admin session
          </h1>
          <p className="mt-1.5 text-body text-text-muted">
            Check the admin service connection, then try again.
          </p>
          <div className="mt-5 flex justify-end">
            <Button
              variant="primary"
              className={GATE_ACTION_CLASS}
              onClick={() => void loadSession(true)}
            >
              Retry
            </Button>
          </div>
        </div>
      </AuthGateFrame>
    );
  }

  if (sessionState.status === 'external_required') {
    return (
      <AuthGateFrame>
        <div className={GATE_PANEL_CLASS}>
          <h1 className="text-title-section text-text">
            External authentication required
          </h1>
          <p className="mt-1.5 text-body text-text-muted">
            Sign in with the configured identity provider, then try again.
          </p>
          <div className="mt-5 flex justify-end">
            <Button
              variant="primary"
              className={GATE_ACTION_CLASS}
              onClick={() => void loadSession(true)}
            >
              Retry
            </Button>
          </div>
        </div>
      </AuthGateFrame>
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
    <AuthGateFrame>
      <div className={GATE_PANEL_CLASS}>
        <h1 className="text-title-section text-text">
          {rejected ? 'Saved admin token was rejected' : 'Admin token required'}
        </h1>
        <p className="mt-1.5 text-body text-text-muted">
          {rejected
            ? 'The admin token saved in this browser no longer works. It may have been rotated. Paste the current admin Bearer token to continue.'
            : 'Paste the admin Bearer token to continue.'}
        </p>
        <form
          className="mt-5 flex flex-col gap-5"
          noValidate
          onSubmit={handleSubmit}
        >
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
              className={cx(INPUT_CLASS, 'font-mono max-sm:h-11')}
              onChange={(event) => {
                setValue(event.target.value);
                setTokenError(undefined);
              }}
              placeholder="paste token"
              ref={tokenInputRef}
              spellCheck={false}
              type="password"
              value={value}
            />
            {tokenError && (
              <FieldError className="text-caption text-danger-text" match>
                {tokenError}
              </FieldError>
            )}
          </Field>
          <div className="flex justify-end">
            <Button
              disabled={submitting || !value.trim()}
              loading={submitting}
              className={GATE_ACTION_CLASS}
              type="submit"
              variant="primary"
            >
              Sign in
            </Button>
          </div>
        </form>
      </div>
    </AuthGateFrame>
  );
}

/**
 * Signed-out frame: the brand mark and name on the ground, then one flat
 * panel. The page's single primary action lives inside the panel.
 */
function AuthGateFrame({ children }: { children: ReactNode }) {
  return (
    <div className="min-h-dvh w-full flex items-center justify-center bg-bg text-text px-4 py-8">
      <div className="w-full max-w-sm">
        <div className="mb-6 flex items-center justify-center gap-2.5">
          <BrandMark size={28} />
          <span className="text-title-section text-text">cc-lb admin</span>
        </div>
        {children}
      </div>
    </div>
  );
}
