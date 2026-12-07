import { createFileRoute } from '@tanstack/react-router';
import { PluginsPage } from '../components/plugins/PluginsPage';

export const Route = createFileRoute('/plugins')({
  component: PluginsRoute,
  validateSearch: (
    search: Record<string, unknown>,
  ): {
    plugin: string | undefined;
    action: 'upload' | undefined;
    tab?: 'defaults';
  } => {
    return {
      plugin: typeof search.plugin === 'string' ? search.plugin : undefined,
      action: search.action === 'upload' ? ('upload' as const) : undefined,
      tab: search.tab === 'defaults' ? ('defaults' as const) : undefined,
    };
  },
});

function PluginsRoute() {
  return <PluginsPage />;
}
