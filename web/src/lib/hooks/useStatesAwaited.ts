import type { ProviderFamily } from '../providers';
import { useUpstreamStates } from './useUpstreamStates';

/**
 * Whether any first answer about the upstreams of a provider, or of all, is
 * still on its way: what is said about them may change until then.
 */
export function useStatesAwaited(provider?: ProviderFamily): boolean {
  const { awaited, byId } = useUpstreamStates();
  return (
    awaited.shared ||
    [...awaited.billing].some(
      (id) => !provider || byId.get(id)?.provider === provider,
    )
  );
}
