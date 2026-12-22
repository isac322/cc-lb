import { useHealth } from '../../lib/queries';

export type Connection = 'live' | 'connecting' | 'down';

/** `status` stands alone in the top bar; `label` follows "Admin API". */
export const CONNECTION_COPY: Record<
  Connection,
  { label: string; status: string; dot: string }
> = {
  live: { label: 'Connected', status: 'Server connected', dot: 'ok' },
  connecting: {
    label: 'Connecting',
    status: 'Connecting to server',
    dot: 'neutral',
  },
  down: { label: 'Not reachable', status: 'Server offline', dot: 'danger' },
};

/** Health of the admin API, from the shared health poll. */
export function useConnection() {
  const health = useHealth();
  const connection: Connection = health.isError
    ? 'down'
    : health.isLoading || health.failureCount > 0
      ? 'connecting'
      : 'live';
  return {
    connection,
    /** The first request is still under way, which is not a problem yet. */
    settling: health.isLoading && health.failureCount === 0,
    version:
      import.meta.env.VITE_CC_LB_VERSION || health.data?.version || null,
  };
}
