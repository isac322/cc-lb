import { createFileRoute, useNavigate } from '@tanstack/react-router';
import { useCallback } from 'react';
import {
  FederationPage,
  type FederationSearch,
} from '../components/federation/page/FederationPage';

export type FederationTab = NonNullable<FederationSearch['tab']>;

export const Route = createFileRoute('/federation')({
  validateSearch: (search: Record<string, unknown>): FederationSearch => ({
    tab:
      search.tab === 'setup' ||
      search.tab === 'manual' ||
      search.tab === 'config'
        ? search.tab
        : undefined,
    selectedId:
      typeof search.selectedId === 'string' && search.selectedId
        ? search.selectedId
        : undefined,
    dialog: search.dialog === 'add-rule' ? search.dialog : undefined,
  }),
  component: FederationRoute,
});

function FederationRoute() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const onSearch = useCallback(
    (next: FederationSearch, options?: { replace?: boolean }) =>
      void navigate({
        search: (prev) => ({
          ...prev,
          tab: next.tab,
          selectedId: next.selectedId,
          dialog: next.dialog,
        }),
        replace: options?.replace,
        resetScroll: false,
      }),
    [navigate],
  );
  return <FederationPage search={search} onSearch={onSearch} />;
}
