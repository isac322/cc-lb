import { isPermissionDenied } from '../../../lib/api';
import {
  usePluginChain,
  usePluginRegistry,
  useRouterTerminalStrategy,
} from '../../../lib/queries';
import {
  byOrder,
  changesPhrase,
  picksPhrase,
  type RouterPreference,
} from './model';

export interface RoutingSummary {
  state: 'loading' | 'denied' | 'error' | 'ready';
  /** How an upstream is picked, e.g. "Subscriptions first, then first available". */
  picks: string;
  /** Whether requests are changed before they are sent. */
  changes: string;
  /** Why it could not be read. */
  error?: unknown;
  retry: () => void;
}

export function useRoutingSummary(
  principalId: string,
  preference: RouterPreference,
): RoutingSummary {
  const router = usePluginChain(principalId, 'router');
  const shape = usePluginChain(principalId, 'shape');
  const strategy = useRouterTerminalStrategy(principalId);
  const registry = usePluginRegistry();
  const queries = [router, shape, strategy];
  const retry = () => {
    for (const query of [...queries, registry]) {
      if (query.isError) void query.refetch();
    }
  };
  if (queries.some((query) => isPermissionDenied(query.error))) {
    return { state: 'denied', picks: '', changes: '', retry };
  }
  if (!router.data || !shape.data || !strategy.data) {
    const failed = queries.find((query) => query.isError);
    return {
      state: failed ? 'error' : 'loading',
      picks: '',
      changes: '',
      error: failed?.error,
      retry,
    };
  }
  if (registry.isLoading) {
    return { state: 'loading', picks: '', changes: '', retry };
  }
  const plugins = registry.data?.entries ?? [];
  return {
    state: 'ready',
    picks: picksPhrase(
      byOrder(router.data.entries).map((entry) => entry.wasm_registry_id),
      strategy.data.strategy,
      plugins,
      preference,
    ),
    changes: changesPhrase(
      byOrder(shape.data.entries)[0]?.wasm_registry_id ?? null,
      plugins,
    ),
    retry,
  };
}
