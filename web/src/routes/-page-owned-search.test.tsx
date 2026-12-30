// What a page keeps in its address stays there: another page neither inherits
// Logs' provider nor its range. Runs on the app's own route tree, because the
// root route is where search params used to be carried along.
import { QueryClient } from '@tanstack/react-query';
import { createMemoryHistory, createRouter } from '@tanstack/react-router';
import { describe, expect, test } from 'vitest';
import { logsLink } from '../lib/links';
import { routeTree } from '../routeTree.gen';

async function open(path: string) {
  const router = createRouter({
    routeTree,
    context: { queryClient: new QueryClient() },
    history: createMemoryHistory({ initialEntries: [path] }),
  });
  await router.load();
  return router;
}

describe('leaving Logs', () => {
  test.each([
    '/',
    '/providers/openai',
    '/upstreams',
    '/principals',
    '/federation',
    '/connect',
    '/audit',
    '/settings',
  ])('takes neither provider nor range to %s', async (to) => {
    const router = await open('/logs?provider=anthropic&range=1h');
    const { search } = router.buildLocation({ to } as never);
    expect(search).not.toHaveProperty('provider');
    expect(search).not.toHaveProperty('range');
  });

  test('a link to another request does not inherit them either', async () => {
    const router = await open('/logs?provider=anthropic&range=1h');
    const { href } = router.buildLocation(logsLink({ request: 'r-1' }));
    expect(href).toBe('/logs?request=r-1');
  });
});

describe('a Logs address', () => {
  test('keeps its provider and range when opened', async () => {
    const router = await open('/logs?provider=openai&range=1h');
    expect(router.state.location.href).toBe('/logs?provider=openai&range=1h');
    expect(router.state.matches.at(-1)?.search).toMatchObject({
      provider: 'openai',
      range: '1h',
    });
  });

  // `all` is in older links and meant no filter.
  test.each(['all', 'nobody'])('reads provider=%s as none', async (value) => {
    const router = await open(`/logs?provider=${value}&range=2d`);
    const search = router.state.matches.at(-1)?.search as
      | Record<string, unknown>
      | undefined;
    expect(search).toBeDefined();
    expect(search?.provider).toBeUndefined();
    expect(search?.range).toBeUndefined();
  });
});

test.each(['/', '/providers/openai', '/upstreams', '/principals', '/audit'])(
  '%s reads only a known range from its address',
  async (path) => {
    const rangeOf = async (range: string) => {
      const router = await open(`${path}?range=${range}`);
      const search = router.state.matches.at(-1)?.search as
        | Record<string, unknown>
        | undefined;
      return search?.range;
    };
    expect(await rangeOf('24h')).toBe('24h');
    expect(await rangeOf('2d')).toBeUndefined();
  },
);
