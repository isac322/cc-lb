import { createContext, type ReactNode, useContext, useMemo } from 'react';
import type { AuthSession } from './api';

export type AdminSession = AuthSession & {
  can: (permission: string) => boolean;
  refreshSession: () => Promise<void>;
  setViewAsRole: (roleId: string | null) => Promise<void>;
};

const AuthSessionContext = createContext<AdminSession | null>(null);
const NOOP_SET_VIEW_AS = async () => {};

export function AuthSessionProvider({
  children,
  session,
  refreshSession,
  setViewAsRole = NOOP_SET_VIEW_AS,
}: {
  children: ReactNode;
  session: AuthSession;
  refreshSession: AdminSession['refreshSession'];
  setViewAsRole?: AdminSession['setViewAsRole'];
}) {
  const value = useMemo<AdminSession>(() => {
    const grants = new Set(session.permissions);
    return {
      ...session,
      can: (permission) => grants.has(permission),
      refreshSession,
      setViewAsRole,
    };
  }, [session, refreshSession, setViewAsRole]);
  return (
    <AuthSessionContext.Provider value={value}>
      {children}
    </AuthSessionContext.Provider>
  );
}

export function useAuthSessionContext(): AdminSession | null {
  return useContext(AuthSessionContext);
}

const ALLOW_ORDINARY = () => true;

/** Ordinary admin routes enforce the grants only in enforce mode. */
export function useOrdinaryPermission(): AdminSession['can'] {
  const session = useAuthSessionContext();
  return session?.mode === 'enforce' || session?.view_as != null
    ? session.can
    : ALLOW_ORDINARY;
}
