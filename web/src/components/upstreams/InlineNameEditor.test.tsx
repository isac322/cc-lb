import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router';
import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Upstream } from '../../lib/queries';
import * as queries from '../../lib/queries';
import { idleMutation } from '../../lib/test-utils/hook-results';
import { renderRouted } from '../../lib/test-utils/routed';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { undoToast } from '../kit/undoToast';
import { InlineNameEditor } from './InlineNameEditor';

vi.mock('../kit/undoToast', () => ({ undoToast: vi.fn() }));

vi.mock('../../lib/queries', async () => {
  const actual = (await vi.importActual('../../lib/queries')) as typeof queries;
  return {
    ...actual,
    useUpdateUpstream: vi.fn(),
  };
});

const upstream: Upstream = {
  id: 'upstream-api-key',
  name: 'API Key Primary',
  kind: 'anthropic_api_key',
  enabled: true,
  spec_revision: 7,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

const mutateAsync = vi.fn(() => new Promise<Upstream>(() => {}));

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(queries.useUpdateUpstream).mockImplementation(() =>
    idleMutation({ mutateAsync }),
  );
});

afterEach(cleanup);

describe('InlineNameEditor commit boundary', () => {
  test.each([
    ['Escape', '{Escape}'],
    ['Enter without a change', '{Enter}'],
    ['a saved name', 'x{Enter}'],
  ])('%s gives focus back to the name', async (_, keys) => {
    mutateAsync.mockImplementationOnce(async () => upstream);
    const user = createSdkUser();
    renderRouted(<InlineNameEditor upstream={upstream} />);
    await user.click(screen.getByText(upstream.name));
    await user.keyboard(keys);
    await waitFor(() => expect(screen.queryByRole('textbox')).toBeNull());
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: upstream.name }),
    );
  });

  test('submits one rename when Enter is followed by blur', async () => {
    const user = createSdkUser();
    const { sdk: agent } = user;
    renderRouted(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox') as HTMLInputElement;
    expect(document.activeElement).toBe(input);
    const [editor] = await agent.query({ kind: 'input' });
    if (!editor) throw new Error('Expected the SDK name editor');
    await agent.act([
      { ref: editor.ref, action: 'setValue', args: ['Renamed upstream'] },
    ]);
    expect(input.value).toBe('Renamed upstream');
    await user.keyboard('{Enter}');
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Next control' }),
    );

    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { name: 'Renamed upstream' },
      spec_revision: upstream.spec_revision,
    });
  });

  test('still saves a changed name on blur', async () => {
    const user = createSdkUser();
    renderRouted(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');
    await user.clear(input);
    await user.type(input, 'Blurred rename');
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Next control' }),
    );

    expect(mutateAsync).toHaveBeenCalledTimes(1);
    expect(mutateAsync).toHaveBeenCalledWith({
      id: upstream.id,
      body: { name: 'Blurred rename' },
      spec_revision: upstream.spec_revision,
    });
  });

  test('cancels an edited name with Escape without saving on blur', async () => {
    const user = createSdkUser();
    renderRouted(
      <>
        <InlineNameEditor upstream={upstream} />
        <button type="button">Next control</button>
      </>,
    );

    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');
    await user.clear(input);
    await user.type(input, 'Do not save');
    await user.keyboard('{Escape}');
    // Something changed, so it asks first, and asking does not save.
    await user.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await waitFor(() => expect(screen.queryByRole('textbox')).toBeNull());
    await user.click(screen.getByRole('button', { name: 'Next control' }));
    expect(screen.queryByRole('textbox')).toBeNull();

    expect(mutateAsync).not.toHaveBeenCalled();
    expect(screen.getByText(upstream.name)).toBeDefined();
  });

  test('Undo gives the old name back', async () => {
    const renamed = { ...upstream, name: 'New name', spec_revision: 8 };
    mutateAsync.mockImplementation(async () => renamed);
    const user = createSdkUser();
    renderRouted(<InlineNameEditor upstream={upstream} />);
    await user.click(screen.getByText(upstream.name));
    const input = screen.getByRole('textbox');
    await user.clear(input);
    await user.type(input, 'New name{Enter}');
    await waitFor(() => expect(undoToast).toHaveBeenCalledTimes(1));
    vi.mocked(undoToast).mock.lastCall?.[0].onUndo();
    await waitFor(() => expect(mutateAsync).toHaveBeenCalledTimes(2));
    expect(mutateAsync).toHaveBeenLastCalledWith({
      id: upstream.id,
      body: { name: upstream.name },
      spec_revision: 8,
    });
  });
});

test('leaving without a blur asks about a typed name', async () => {
  const user = createSdkUser();
  const history = createMemoryHistory({
    initialEntries: ['/?selectedId=upstream-api-key'],
  });
  const router = createRouter({
    routeTree: createRootRoute({
      component: () => <InlineNameEditor upstream={upstream} />,
    }),
    history,
  });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByText(upstream.name));
  await user.type(screen.getByRole('textbox'), ' typed');
  // No blur comes first, as with the browser's Back button.
  act(() => {
    void router.navigate({ to: '/', search: { selectedId: 'other' } as never });
  });
  await screen.findByRole('button', { name: 'Keep editing' });
  expect(router.state.location.search).toEqual({
    selectedId: 'upstream-api-key',
  });
  expect(mutateAsync).not.toHaveBeenCalled();
});
