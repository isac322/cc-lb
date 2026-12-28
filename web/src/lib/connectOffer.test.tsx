// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  qk,
  useCreateFederationIssuer,
  useCreateFederationRule,
  useCreatePrincipal,
  useDeleteFederationIssuer,
  useDeleteFederationRule,
  useDeletePrincipal,
  useUpdateFederationConnect,
  useUpdateFederationIssuer,
  useUpdateFederationRule,
} from './queries';

const RULE = {
  issuer_id: 'fdis_1',
  name: 'everyone',
  match_claims: {},
  mapping_mode: 'explicit_principal',
  token_ttl_secs: 900,
  enabled: true,
} as const;
const ISSUER = {
  name: 'okta',
  issuer_url: 'https://okta.example.com',
  audiences: ['cc-lb'],
  enabled: true,
};
const EXISTING = { id: 'one', revision: 1 };

beforeEach(() => {
  vi.stubGlobal('fetch', async () => Response.json({}));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

/** Each hook with one save, so that the variables keep their types. */
const SAVES: [string, () => () => Promise<unknown>][] = [
  [
    'the Connect choice',
    () => {
      const { mutateAsync } = useUpdateFederationConnect();
      const body = { default_issuer_id: 'one', hidden_issuer_ids: [] };
      return () => mutateAsync({ revision: 0, body });
    },
  ],
  [
    'a new provider',
    () => {
      const { mutateAsync } = useCreateFederationIssuer();
      return () => mutateAsync(ISSUER);
    },
  ],
  [
    'a changed provider',
    () => {
      const { mutateAsync } = useUpdateFederationIssuer();
      return () => mutateAsync({ ...EXISTING, body: { enabled: false } });
    },
  ],
  [
    'a deleted provider',
    () => {
      const { mutateAsync } = useDeleteFederationIssuer();
      return () => mutateAsync(EXISTING);
    },
  ],
  [
    'a new rule',
    () => {
      const { mutateAsync } = useCreateFederationRule();
      return () => mutateAsync(RULE);
    },
  ],
  [
    'a changed rule',
    () => {
      const { mutateAsync } = useUpdateFederationRule();
      return () => mutateAsync({ ...EXISTING, body: { enabled: false } });
    },
  ],
  [
    'a deleted rule',
    () => {
      const { mutateAsync } = useDeleteFederationRule();
      return () => mutateAsync(EXISTING);
    },
  ],
  [
    'a new principal',
    () => {
      const { mutateAsync } = useCreatePrincipal();
      return () => mutateAsync({ name: 'first', kind: 'machine' });
    },
  ],
  [
    'a deleted principal',
    () => {
      const { mutateAsync } = useDeletePrincipal();
      return () => mutateAsync(EXISTING);
    },
  ],
];

test.each(SAVES)('Connect reads again after %s', async (_name, useSave) => {
  const client = new QueryClient();
  client.setQueryData(qk.connect, {});
  const { result } = renderHook(useSave, {
    wrapper: ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    ),
  });
  await act(() => result.current());
  expect(client.getQueryState(qk.connect)?.isInvalidated).toBe(true);
});
