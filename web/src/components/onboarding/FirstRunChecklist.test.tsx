// @vitest-environment jsdom
import { cleanup, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  overviewServer,
  renderOverview,
} from '../../lib/test-utils/overviewPage';
import { Answer, upstreamOf } from '../../lib/test-utils/upstreamsPage';

const claude = upstreamOf('anthropic_api_key', 'claude-key');
const alice = { p1: 'Alice' };

/** The keys of the principal `p1`, one per revocation time. */
const keys = (...revoked: (number | null)[]) => ({
  'principals/p1/keys': () => ({
    keys: revoked.map((revoked_at_unix_secs, index) => ({
      id: `k${index}`,
      revoked_at_unix_secs,
    })),
  }),
});
const answered = {
  'events/recent': () => ({
    events: [
      {
        event_id: 'e',
        request_id: 'r',
        ts: 1,
        ts_ms: 1000,
        status: 200,
        duration_ms: 1,
      },
    ],
    count: 1,
    limit: 1,
    observed: true,
  }),
};

/** The step that comes next, once the list says `progress`. */
async function nextStep(progress: string) {
  await screen.findByText(progress);
  const step = screen
    .getByTestId('first-run')
    .querySelector<HTMLElement>('[aria-current="step"]');
  if (!step) throw new Error('No step is next');
  return within(step);
}

beforeEach(() => {
  vi.stubGlobal(
    'EventSource',
    class {
      close() {}
      addEventListener() {}
    },
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('FirstRunChecklist', () => {
  it('starts with an upstream', async () => {
    overviewServer();
    await renderOverview();
    const step = await nextStep('0 of 4 done');
    expect(
      step.getByRole('link', { name: 'Add upstream' }).getAttribute('href'),
    ).toBe('/upstreams?action=new');
  });

  it('then asks for a principal, then for its key', async () => {
    const server = overviewServer({ upstreams: [claude] });
    const { unmount } = await renderOverview();
    const principal = await nextStep('1 of 4 done');
    expect(
      principal
        .getByRole('link', { name: 'Add principal' })
        .getAttribute('href'),
    ).toBe('/principals?action=new');
    unmount();

    // A revoked key opens nothing.
    server.principals = alice;
    Object.assign(server.replies, keys(1));
    await renderOverview();
    const key = await nextStep('2 of 4 done');
    const href = key
      .getByRole('link', { name: 'Issue key for Alice' })
      .getAttribute('href');
    expect(href).toContain('selectedId=p1');
    expect(href).toContain('dialog=issue-key');
  });

  it('ends with the client, and leaves after the first answered request', async () => {
    const server = overviewServer({
      upstreams: [claude],
      principals: alice,
      replies: keys(1, null),
    });
    const { unmount } = await renderOverview();
    const client = await nextStep('3 of 4 done');
    expect(
      client.getByRole('link', { name: 'Open Connect' }).getAttribute('href'),
    ).toBe('/connect');
    unmount();

    Object.assign(server.replies, answered);
    await renderOverview();
    await screen.findByRole('heading', { name: 'Pool usage' });
    await vi.waitFor(() =>
      expect(
        server.requests.some(
          ({ path, url }) =>
            path === 'events/recent' &&
            url.searchParams.get('status_class') === '2xx',
        ),
      ).toBe(true),
    );
    expect(screen.queryByText('Set up cc-lb')).toBeNull();
  });

  it('comes back when the last upstream is gone, whatever once succeeded', async () => {
    overviewServer({
      principals: alice,
      replies: { ...keys(null), ...answered },
    });
    await renderOverview();
    const step = await nextStep('3 of 4 done');
    expect(step.getByRole('link', { name: 'Add upstream' })).toBeDefined();
  });

  it('says that a list could not be read instead of asking for the step again', async () => {
    const server = overviewServer({
      replies: { principals: new Answer(500, { error: 'internal' }) },
    });
    await renderOverview();
    expect(await screen.findByText('Could not load principals')).toBeDefined();
    expect(screen.queryByTestId('first-run')).toBeNull();
    server.replies.principals = { principals: [] };
    screen.getByRole('button', { name: 'Retry' }).click();
    await nextStep('0 of 4 done');
  });

  it('offers no action to a role that may not take it', async () => {
    overviewServer();
    await renderOverview('/', {
      permissions: ['upstreams:read', 'principals:read', 'request_events:list'],
    });
    const step = await nextStep('0 of 4 done');
    expect(step.getByText('Add an upstream')).toBeDefined();
    expect(step.queryByRole('link')).toBeNull();
  });
});
