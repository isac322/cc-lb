import type * as ReactRouterModule from '@tanstack/react-router';
import { cleanup, render, screen } from '@testing-library/react';
import type { ComponentType } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { ApiError, type Upstream } from '../lib/api';
import { PreviewProvider, type PreviewSearch } from '../lib/previewControls';
import * as queries from '../lib/queries';
import {
  failedQuery,
  pendingQuery,
  successQuery,
} from '../lib/test-utils/hook-results';
import { Route } from './index';

const pages = vi.hoisted(() => ({
  fallback: vi.fn(() => <div>Default overview</div>),
  multi: vi.fn(() => <div>Multi-provider overview</div>),
  single: vi.fn(({ provider }: { provider: string }) => (
    <div>{provider} overview</div>
  )),
  search: {} as PreviewSearch,
}));

vi.mock('@tanstack/react-router', async (importOriginal) => ({
  ...(await importOriginal<typeof ReactRouterModule>()),
  useRouterState: () => pages.search,
}));
vi.mock('../lib/queries', async (importOriginal) => ({
  ...(await importOriginal<typeof queries>()),
  useUpstreams: vi.fn(),
}));
vi.mock('../designs/registry', () => ({
  defaultDesign: { OverviewPage: pages.fallback },
}));
vi.mock('../overview', () => ({
  MultiProviderOverview: pages.multi,
  ProviderOverviewPage: pages.single,
}));

const Overview = Route.options.component as ComponentType;
const INVENTORY: Upstream[] = (
  ['anthropic_oauth', 'openai_oauth'] as const
).map((kind) => ({
  id: kind,
  name: kind,
  kind,
  enabled: true,
  base_url: null,
  spec_revision: 1,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
}));

afterEach(() => {
  cleanup();
  pages.search = {};
  vi.clearAllMocks();
});

it('does not mount a usage or live-stream page until inventory resolves', () => {
  vi.mocked(queries.useUpstreams).mockReturnValue(pendingQuery());
  const { rerender } = render(<Overview />);
  expect(screen.getByRole('heading', { name: 'Overview' })).toBeDefined();
  expect(
    screen.getByRole('status', { name: 'Loading upstreams' }),
  ).toBeDefined();
  expect(pages.fallback).not.toHaveBeenCalled();
  expect(pages.multi).not.toHaveBeenCalled();
  expect(pages.single).not.toHaveBeenCalled();

  vi.mocked(queries.useUpstreams).mockReturnValue(
    successQuery({ upstreams: [] }),
  );
  rerender(<Overview />);
  expect(screen.getByText('Default overview')).toBeDefined();
});

it.each([
  { previewProviders: undefined, expected: 'Multi-provider overview' },
  { previewProviders: 'openai', expected: 'openai overview' },
])(
  'renders $expected once the inventory resolves',
  ({ previewProviders, expected }) => {
    pages.search = { previewProviders };
    vi.mocked(queries.useUpstreams).mockReturnValue(pendingQuery());
    const { rerender } = render(
      <PreviewProvider>
        <Overview />
      </PreviewProvider>,
    );
    expect(pages.fallback).not.toHaveBeenCalled();

    vi.mocked(queries.useUpstreams).mockReturnValue(
      successQuery({ upstreams: INVENTORY }),
    );
    rerender(
      <PreviewProvider>
        <Overview />
      </PreviewProvider>,
    );
    expect(screen.getByText(expected)).toBeDefined();
    expect(pages.fallback).not.toHaveBeenCalled();
  },
);

it.each([403, 500])(
  'preserves the fallback when inventory returns %i',
  (status) => {
    vi.mocked(queries.useUpstreams).mockReturnValue(
      failedQuery(
        new ApiError(status, 'unavailable', null, 'Inventory unavailable'),
      ),
    );
    render(<Overview />);
    expect(screen.getByText('Default overview')).toBeDefined();
  },
);
