import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { scopeBilling } from '../../overview/BillingNotice';

/**
 * The one count behind the badge and the tab title. Null while the first
 * billing checks run: they can add to it, and a number that jumps misleads.
 */
export function useNeedsActionCount() {
  const { needsAction, billing, byId } = useUpstreamStates();
  const checks = scopeBilling(billing, undefined, byId);
  return {
    count: checks.pending.length > 0 ? null : needsAction.length,
    checks,
  };
}
