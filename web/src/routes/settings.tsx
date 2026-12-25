import {
  createFileRoute,
  useLocation,
  useNavigate,
} from '@tanstack/react-router';
import { useCallback } from 'react';
import {
  SettingsPage,
  type SettingsSearchParams,
} from '../components/settings-config';
import { DocumentFrame } from '../components/ui/PageFrame';

export const Route = createFileRoute('/settings')({
  validateSearch: (search: Record<string, unknown>): SettingsSearchParams => ({
    category: typeof search.category === 'string' ? search.category : undefined,
    field: typeof search.field === 'string' ? search.field : undefined,
    q: typeof search.q === 'string' ? search.q : undefined,
  }),
  component: SettingsRoute,
});

function SettingsRoute() {
  const search = Route.useSearch();
  const hash = useLocation({ select: (location) => location.hash });
  const navigate = useNavigate({ from: Route.fullPath });
  const onNavigate = useCallback(
    (next: SettingsSearchParams, options?: { replace?: boolean }) =>
      void navigate({ search: next, resetScroll: false, ...options }),
    [navigate],
  );
  return (
    <DocumentFrame title="Settings">
      <SettingsPage search={search} hash={hash} onNavigate={onNavigate} />
    </DocumentFrame>
  );
}
