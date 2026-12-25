import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as authSession from '../../../../lib/authSession';
import type {
  PluginChainEntry,
  PluginEntry,
  Principal,
} from '../../../../lib/queries';
import { renderRouted } from '../../../../lib/test-utils/routed';
import type { RouterPreference } from '../model';
import { RoutingDrawer } from '../RoutingDrawer';
import { useRoutingSummary } from '../useRoutingSummary';

// The drawer runs with its real queries and writes against this small server,
// which checks revisions like the real one.
const ID = 'p-1';
const pluginOf = (id: string, slot: string) =>
  ({
    id,
    name: id,
    description: `${id} plugin`,
    metadata: null,
    sha256_hex: '',
    supported_slots: [slot],
    is_builtin: false,
  }) as unknown as PluginEntry;
const PLUGINS = [
  pluginOf('subscription-preference', 'router'),
  pluginOf('reserve', 'router'),
  pluginOf('spread', 'router'),
  pluginOf('tagger', 'shape'),
  pluginOf('trimmer', 'shape'),
];

let entries: PluginChainEntry[];
let terminal: { strategy: string; revision: number };
let writes: string[];
/** Answers a request instead of the server when it returns a response. */
let intercept: (method: string, path: string) => Response | undefined;

const entryOf = (
  id: string,
  slot: 'router' | 'shape',
  order = 1000,
  config: unknown = {},
) =>
  ({
    id: `e-${id}`,
    principal_id: ID,
    slot,
    order,
    wasm_registry_id: id,
    config,
    revision: 1,
  }) as unknown as PluginChainEntry;

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
const chain = (slot: string) =>
  entries
    .filter((entry) => entry.slot === slot)
    .sort((a, b) => a.order - b.order);
const names = (slot: string) =>
  chain(slot).map((entry) => entry.wasm_registry_id);

async function serve(input: RequestInfo | URL, init?: RequestInit) {
  const request =
    input instanceof Request
      ? input
      : new Request(new URL(String(input), 'http://localhost'), init);
  const url = new URL(request.url);
  const path = url.pathname.replace('/admin/v1/', '');
  const { method } = request;
  const intercepted = intercept(method, path);
  if (intercepted) return intercepted;
  const body = method === 'GET' ? null : await request.text();
  const data = body ? JSON.parse(body) : null;
  const ifMatch = Number(
    (request.headers.get('If-Match') ?? '').replace(/\D/g, ''),
  );
  const stale = () => json({ error: 'stale_revision' }, 412);

  if (method === 'GET') {
    if (path === 'plugins/registry') return json({ entries: PLUGINS });
    if (path === `principals/${ID}/router-terminal`) return json(terminal);
    if (path === `principals/${ID}/plugin-chain`) {
      return json({ entries: chain(url.searchParams.get('slot') ?? '') });
    }
    return json({ principals: [] });
  }
  if (path === `principals/${ID}/plugin-chain`) {
    writes.push(`add ${data.wasm_registry_id}`);
    const entry = entryOf(
      data.wasm_registry_id,
      data.slot,
      Math.max(0, ...chain(data.slot).map(({ order }) => order)) + 1000,
    );
    entries.push(entry);
    return json(entry, 201);
  }
  if (path === `principals/${ID}/plugin-chain/reorder`) {
    writes.push('reorder');
    for (const { id, order, expected_revision } of data.entries) {
      const entry = entries.find((item) => item.id === id);
      if (!entry || entry.revision !== expected_revision) return stale();
      Object.assign(entry, { order, revision: entry.revision + 1 });
    }
    return json({ entries: chain('router') });
  }
  if (path.startsWith('plugin-chain-entries/')) {
    const entry = entries.find(({ id }) => path.endsWith(id));
    if (entry?.revision !== ifMatch) return stale();
    writes.push(`remove ${entry.wasm_registry_id}`);
    entries = entries.filter((item) => item !== entry);
    return new Response(null, { status: 204 });
  }
  if (path === `principals/${ID}/router-terminal`) {
    if (terminal.revision !== ifMatch) return stale();
    writes.push(`strategy ${data.strategy}`);
    terminal = { strategy: data.strategy, revision: terminal.revision + 1 };
    return json(terminal);
  }
  return json({ error: 'not_found' }, 404);
}

const principal: Principal = {
  id: ID,
  name: 'ada',
  kind: 'human',
  enabled: true,
  revision: 1,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
};

async function openDrawer({
  preference = 'hidden',
}: {
  preference?: RouterPreference;
} = {}) {
  const onOpenChange = vi.fn();
  renderRouted(
    <RoutingDrawer
      principal={principal}
      preference={preference}
      open
      onOpenChange={onOpenChange}
    />,
  );
  await screen.findByRole('radiogroup', { name: /^If several upstreams/ });
  return { onOpenChange };
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const press = (name: string | RegExp) => fireEvent.click(button(name));
const pick = (name: string | RegExp) =>
  fireEvent.click(screen.getByRole('radio', { name }));
const steps = () =>
  screen
    .queryAllByRole('button', { name: /^Remove / })
    .map((item) => item.getAttribute('aria-label')?.replace('Remove ', ''));
const saveButton = () => button('Save changes') as HTMLButtonElement;
async function addFilter(name: string) {
  press('Add a filter');
  fireEvent.click(
    await screen.findByRole('button', { name: new RegExp(`^${name}`) }),
  );
}

beforeEach(() => {
  entries = [entryOf('subscription-preference', 'router')];
  terminal = { strategy: 'first-pick', revision: 3 };
  writes = [];
  intercept = () => undefined;
  vi.stubGlobal('fetch', vi.fn(serve));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('RoutingDrawer', () => {
  it('writes nothing until Save, then saves the whole draft and closes', async () => {
    const { onOpenChange } = await openDrawer();
    expect(saveButton().disabled).toBe(true);
    await addFilter('reserve');
    press('Move reserve up');
    expect(steps()).toEqual(['reserve', 'subscription-preference']);
    pick('Random');
    pick(/^tagger/);
    expect(writes).toEqual([]);

    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(names('router')).toEqual(['reserve', 'subscription-preference']);
    expect(names('shape')).toEqual(['tagger']);
    expect(terminal.strategy).toBe('random');
  });

  it('writes only what changed', async () => {
    const { onOpenChange } = await openDrawer();
    pick('Random');
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual(['strategy random']);
  });

  it('adds the replacement filter before removing the old one', async () => {
    const { onOpenChange } = await openDrawer();
    press('Remove subscription-preference');
    await addFilter('spread');
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual(['add spread', 'remove subscription-preference']);
    expect(names('router')).toEqual(['spread']);
  });

  it('replaces the one plugin that changes requests', async () => {
    entries.push(entryOf('tagger', 'shape'));
    const { onOpenChange } = await openDrawer();
    pick(/^trimmer/);
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(names('shape')).toEqual(['trimmer']);
  });

  it('shows the plugin settings a save would delete, unless put back', async () => {
    entries = [entryOf('reserve', 'router', 1000, { reserve_percent: 20 })];
    await openDrawer();
    press('Remove reserve');
    expect(
      screen.getByText('Saving also deletes these plugin settings'),
    ).toBeDefined();
    expect(screen.getByText('{"reserve_percent":20}')).toBeDefined();
    await addFilter('reserve');
    expect(screen.queryByText('{"reserve_percent":20}')).toBeNull();
    // It is the saved entry again, so there is nothing to save.
    expect(saveButton().disabled).toBe(true);
  });

  it('offers each filter once', async () => {
    await openDrawer();
    press('Add a filter');
    const used = await screen.findByRole('button', {
      name: /^subscription-preference.*Already added/,
    });
    expect(used.hasAttribute('disabled')).toBe(true);
    fireEvent.click(used);
    expect(steps()).toEqual(['subscription-preference']);
    expect(screen.queryByRole('button', { name: /^tagger/ })).toBeNull();
  });

  it.each([
    ['subscription', 'Use subscriptions first'],
    ['gemini-cache', 'Reuse Gemini cache first'],
  ] as const)(
    'puts the %s preference first in one step, explained before and after',
    async (preference, action) => {
      entries = [entryOf('reserve', 'router')];
      const { onOpenChange } = await openDrawer({ preference });
      expect(button(`${action} info`)).toBeDefined();
      press(action);
      expect(steps()).toEqual(['subscription-preference', 'reserve']);
      expect(screen.queryByRole('button', { name: action })).toBeNull();
      expect(button(`${action} info`)).toBeDefined();
      fireEvent.click(saveButton());
      await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
      expect(names('router')).toEqual(['subscription-preference', 'reserve']);
    },
  );

  it('keeps a saved subscriptions step when no subscription is in view', async () => {
    await openDrawer({ preference: 'hidden' });
    expect(steps()).toEqual(['subscription-preference']);
    press('Remove subscription-preference');
    expect(screen.queryByRole('button', { name: /first( info)?$/ })).toBeNull();
  });

  it('refuses to overwrite a newer chain, then saves mine on top', async () => {
    const { onOpenChange } = await openDrawer();
    await addFilter('reserve');
    entries.push(entryOf('tagger', 'shape'));
    fireEvent.click(saveButton());
    const keep = await screen.findByRole('button', {
      name: 'Load latest and keep my changes',
    });
    expect(writes).toEqual([]);
    expect(saveButton().disabled).toBe(true);
    fireEvent.click(keep);
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(names('router')).toEqual(['subscription-preference', 'reserve']);
    expect(names('shape')).toEqual(['tagger']);
  });

  it('can take the newer routing instead', async () => {
    await openDrawer();
    pick('Random');
    entries.push(entryOf('spread', 'router', 2000));
    fireEvent.click(saveButton());
    fireEvent.click(
      await screen.findByRole('button', { name: 'Discard mine' }),
    );
    expect(steps()).toEqual(['subscription-preference', 'spread']);
    expect(
      screen.getByRole('radio', { name: 'First available', checked: true }),
    ).toBeDefined();
    expect(saveButton().disabled).toBe(true);
    expect(writes).toEqual([]);
  });

  it('says when a save stopped halfway, and finishes it without repeats', async () => {
    const { onOpenChange } = await openDrawer();
    await addFilter('reserve');
    pick('Random');
    intercept = (method) =>
      method === 'PUT'
        ? json({ error: { code: 'internal', message: 'disk full' } }, 500)
        : undefined;
    fireEvent.click(saveButton());
    expect(
      await screen.findByText('Routing was only partly saved'),
    ).toBeDefined();
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(steps()).toEqual(['subscription-preference', 'reserve']);

    intercept = () => undefined;
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual(['add reserve', 'strategy random']);
  });

  it('says when nothing was saved', async () => {
    await openDrawer();
    pick('Random');
    intercept = (method) =>
      method === 'PUT' ? json({ error: 'internal' }, 500) : undefined;
    fireEvent.click(saveButton());
    expect(await screen.findByText('Routing was not saved')).toBeDefined();
    expect(
      screen.getByRole('radio', { name: 'Random', checked: true }),
    ).toBeDefined();
  });

  it('asks before an unsaved draft is thrown away', async () => {
    const { onOpenChange } = await openDrawer();
    pick('Random');
    press('Close');
    expect(onOpenChange).not.toHaveBeenCalled();
    fireEvent.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual([]);
  });

  it('moves one step on when clicked twice at the same spot', async () => {
    await openDrawer();
    await addFilter('reserve');
    await addFilter('spread');
    const click = (name: string) =>
      fireEvent.click(button(name), { detail: 1, clientX: 50, clientY: 80 });
    click('Move subscription-preference down');
    expect(steps()).toEqual(['reserve', 'subscription-preference', 'spread']);
    // Its neighbour's arrow now lies under the pointer.
    click('Move reserve down');
    expect(steps()).toEqual(['reserve', 'spread', 'subscription-preference']);
  });

  it('starts at the part that was asked for', async () => {
    renderRouted(
      <RoutingDrawer
        principal={principal}
        preference="hidden"
        open
        startAt="changes"
        onOpenChange={() => {}}
      />,
    );
    const part = await screen.findByRole('radiogroup', {
      name: 'Shape plugin',
    });
    await waitFor(() =>
      expect(part.contains(document.activeElement)).toBe(true),
    );
  });

  it('retries when the routing cannot be read', async () => {
    intercept = (_method, path) =>
      path.endsWith('router-terminal')
        ? json({ error: 'busy' }, 500)
        : undefined;
    renderRouted(
      <RoutingDrawer
        principal={principal}
        preference="hidden"
        open
        onOpenChange={() => {}}
      />,
    );
    expect(await screen.findByText('Could not load routing')).toBeDefined();
    intercept = () => undefined;
    press('Retry');
    expect(
      await screen.findByRole('button', {
        name: 'Remove subscription-preference',
      }),
    ).toBeDefined();
  });

  it('explains what a plugin does without leaving the draft', async () => {
    await openDrawer();
    pick('Random');
    press('subscription-preference');
    const detail = await screen.findByRole('dialog', {
      name: /subscription-preference/,
    });
    fireEvent.click(within(detail).getByRole('button', { name: 'Close' }));
    await waitFor(() =>
      expect(
        screen.queryByRole('dialog', { name: /subscription-preference/ }),
      ).toBeNull(),
    );
    expect(
      screen.getByRole('radio', { name: 'Random', checked: true }),
    ).toBeDefined();
  });
});

describe('RoutingDrawer permissions', () => {
  const deny = (...denied: string[]) =>
    vi
      .spyOn(authSession, 'useOrdinaryPermission')
      .mockReturnValue((permission) => !denied.includes(permission));

  it('shows filters read-only without plugin_chains:update', async () => {
    deny('plugin_chains:update');
    const { onOpenChange } = await openDrawer({
      preference: 'subscription',
    });
    press('Remove subscription-preference');
    expect(steps()).toEqual(['subscription-preference']);
    expect(screen.queryByRole('button', { name: 'Add a filter' })).toBeNull();
    pick(/^tagger/);
    expect(saveButton().disabled).toBe(true);
    pick('Random');
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual(['strategy random']);
  });

  it('keeps the strategy read-only without principals:update', async () => {
    deny('principals:update');
    await openDrawer();
    pick('Random');
    expect(saveButton().disabled).toBe(true);
    await addFilter('reserve');
    expect(saveButton().disabled).toBe(false);
  });

  it('still changes the strategy when the filters may not be read', async () => {
    deny('plugin_chains:update');
    intercept = (_method, path) =>
      path.endsWith('plugin-chain')
        ? json({ error: 'forbidden' }, 403)
        : undefined;
    const { onOpenChange } = await openDrawer();
    expect(
      screen.getByText(/need permission to see the filters/),
    ).toBeDefined();
    expect(steps()).toEqual([]);
    pick('Random');
    fireEvent.click(saveButton());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(writes).toEqual(['strategy random']);
  });
});

describe('useRoutingSummary', () => {
  function Summary({
    preference = 'subscription',
  }: {
    preference?: RouterPreference;
  }) {
    const { state, picks, changes } = useRoutingSummary(ID, preference);
    return <output>{[state, picks, changes].join(' | ')}</output>;
  }

  it('says the routing in one phrase', async () => {
    entries = [
      entryOf('reserve', 'router', 2000),
      entryOf('spread', 'router', 3000),
      entryOf('subscription-preference', 'router', 1000),
      entryOf('tagger', 'shape'),
    ];
    terminal.strategy = 'random';
    renderRouted(<Summary />);
    expect(
      await screen.findByText(
        'ready | Subscriptions first, then 2 filters, then a random one | Yes, with tagger',
      ),
    ).toBeDefined();
  });

  it('names the Gemini cache where there is no subscription', async () => {
    renderRouted(<Summary preference="gemini-cache" />);
    expect(
      await screen.findByText(
        'ready | Gemini cache reuse first, then first available | No',
      ),
    ).toBeDefined();
  });

  it('names the default routing', async () => {
    entries = [];
    renderRouted(<Summary />);
    expect(
      await screen.findByText('ready | First available | No'),
    ).toBeDefined();
  });

  it('does not guess when the chain may not be read', async () => {
    intercept = (_method, path) =>
      path.endsWith('plugin-chain')
        ? json({ error: 'forbidden' }, 403)
        : undefined;
    renderRouted(<Summary />);
    expect(await screen.findByText(/^denied/)).toBeDefined();
  });
});
