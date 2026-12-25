import type { ReactNode } from 'react';

/**
 * Stand-ins for `@tanstack/react-router` where a component under test links or
 * guards unsaved edits but navigation is not what the test is about.
 */
export function Link({
  to,
  search,
  hash,
  params: _params,
  children,
  ...props
}: {
  to: string;
  search?: Record<string, unknown>;
  hash?: string;
  params?: unknown;
  children?: ReactNode;
}) {
  const query = Object.entries(search ?? {}).filter(
    ([, value]) => value !== undefined,
  );
  const path = query.length
    ? `${to}?${new URLSearchParams(query.map(([key, value]) => [key, String(value)]))}`
    : to;
  return (
    <a href={hash ? `${path}#${hash}` : path} {...props}>
      {children}
    </a>
  );
}

export const useBlocker = () => ({
  status: 'idle' as const,
  proceed: undefined,
  reset: undefined,
});

/** No history to add entries to. */
export const useRouter = () => undefined;
