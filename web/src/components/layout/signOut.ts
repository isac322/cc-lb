import { useQueryClient } from '@tanstack/react-query';
import { useCallback } from 'react';
import {
  AUTH_REQUIRED_EVENT,
  type AuthRequiredEventDetail,
} from '../../lib/api';
import { clearAdminToken, getAdminToken } from '../../lib/auth';
import { useAuthSessionContext } from '../../lib/authSession';
import { clearViewAsRoleId } from '../../lib/viewAsRole';

/**
 * Forgets the shared admin token and what was read with it. Null for a person
 * whose identity provider holds the session: only it can end that.
 */
export function useSignOut(): (() => void) | null {
  const queryClient = useQueryClient();
  const shared = useAuthSessionContext()?.kind === 'break_glass';
  const signOut = useCallback(() => {
    clearAdminToken();
    clearViewAsRoleId();
    window.dispatchEvent(
      new CustomEvent<AuthRequiredEventDetail>(AUTH_REQUIRED_EVENT, {
        detail: { authMode: 'static_token', hadToken: false },
      }),
    );
    queryClient.removeQueries({
      predicate: ({ queryKey }) => queryKey[0] !== 'health',
    });
  }, [queryClient]);
  return shared && getAdminToken() !== null ? signOut : null;
}
