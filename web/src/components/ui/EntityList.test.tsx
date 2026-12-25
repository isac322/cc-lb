import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, onTestFinished, test, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import {
  applyEntityListView,
  EntityFilter,
  EntityList,
  type EntityListView,
  type EntityListViewConfig,
  EntityToolbar,
} from './EntityList';

type Item = { id: string; name: string; on: boolean };
type F = 'all' | 'on';
type S = 'name' | 'reverse';

const CONFIG: EntityListViewConfig<Item, F, S> = {
  searchText: (item) => [item.name, item.id],
  defaultFilter: 'all',
  filters: { all: () => true, on: (item) => item.on },
  sorts: {
    name: (a, b) => a.name.localeCompare(b.name),
    reverse: (a, b) => b.name.localeCompare(a.name),
  },
};

function items(count: number): Item[] {
  return Array.from({ length: count }, (_, i) => ({
    id: `id-${i}`,
    name: `Item ${String.fromCharCode(97 + i)}`,
    on: i % 2 === 0,
  }));
}

function renderList(
  list: Item[],
  initialView: EntityListView<F, S>,
  selectedId?: string,
) {
  const onSelect = vi.fn();
  const onViewChange = vi.fn();
  const onClear = vi.fn();

  function List() {
    const [view, setView] = useState(initialView);
    return (
      <EntityList<Item, F, S>
        title="Things"
        noun="things"
        countLine={`${list.length} things`}
        action={null}
        loading={false}
        totalCount={list.length}
        result={applyEntityListView(list, view, CONFIG)}
        toolbar={{
          view,
          filterOptions: [
            { value: 'all', label: 'All' },
            { value: 'on', label: 'On' },
          ],
          sortOptions: [
            { value: 'name', label: 'Name' },
            { value: 'reverse', label: 'Reverse' },
          ],
          onViewChange: (patch) => {
            onViewChange(patch);
            setView((current) => ({ ...current, ...patch }));
          },
          onClear,
        }}
        getId={(item) => item.id}
        renderRow={(item) => ({ name: item.name, caption: item.id })}
        selectedId={selectedId}
        onSelect={onSelect}
        empty={<p>Nothing yet</p>}
        skeletonTestId="thing-skeleton"
      />
    );
  }

  render(<List />);
  return { onSelect, onViewChange, onClear };
}

afterEach(() => cleanup());

describe('applyEntityListView', () => {
  test('a short list ignores search and filter but still sorts', () => {
    const result = applyEntityListView(
      items(3),
      { q: 'zzz', filter: 'on', sort: 'reverse' },
      CONFIG,
    );
    expect(result.toolbar).toBe(false);
    expect(result.narrowed).toBe(false);
    expect(result.visible.map((i) => i.id)).toEqual(['id-2', 'id-1', 'id-0']);
  });

  test('from eight items search and filter combine, case-insensitively', () => {
    const result = applyEntityListView(
      items(8),
      { q: 'ITEM', filter: 'on', sort: 'name' },
      CONFIG,
    );
    expect(result.toolbar).toBe(true);
    expect(result.narrowed).toBe(true);
    expect(result.visible.map((i) => i.id)).toEqual([
      'id-0',
      'id-2',
      'id-4',
      'id-6',
    ]);
    expect(
      applyEntityListView(
        items(8),
        { q: 'id-7', filter: 'all', sort: 'name' },
        CONFIG,
      ).visible.map((i) => i.id),
    ).toEqual(['id-7']);
  });
});

describe('EntityList', () => {
  test('hides the toolbar below eight items', () => {
    renderList(items(3), { q: '', filter: 'all', sort: 'name' });
    expect(screen.queryByTestId('entity-list-search')).toBeNull();
    expect(screen.queryByTestId('entity-list-result-line')).toBeNull();
  });

  test('shows the result line and a distinct no-match state when narrowed', () => {
    const { onClear } = renderList(items(9), {
      q: 'nope',
      filter: 'all',
      sort: 'name',
    });
    expect(screen.getByTestId('entity-list-result-line').textContent).toContain(
      'Showing 0 of 9',
    );
    expect(screen.getByText('No things match “nope”')).toBeDefined();
    expect(screen.queryByText('Nothing yet')).toBeNull();
    fireEvent.click(
      within(screen.getByTestId('entity-list-no-match')).getByRole('button', {
        name: 'Clear search',
      }),
    );
    expect(onClear).toHaveBeenCalledTimes(1);
  });

  test('the X clears only the search and keeps focus in it', async () => {
    const user = createSdkUser();
    const { onViewChange, onClear } = renderList(items(9), {
      q: 'item',
      filter: 'all',
      sort: 'name',
    });
    await user.click(screen.getByRole('button', { name: 'Clear search' }));
    expect(onViewChange.mock.calls).toEqual([[{ q: '' }]]);
    expect(onClear).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(screen.getByRole('searchbox'));
    expect(screen.queryByRole('button', { name: 'Clear search' })).toBeNull();
  });

  test('searches through the SDK and restores rows on Escape', async () => {
    const user = createSdkUser();
    const { onViewChange } = renderList(items(9), {
      q: '',
      filter: 'all',
      sort: 'name',
    });
    const input = screen.getByRole('searchbox', { name: 'Search things' });
    const list = screen.getByRole('list', { name: 'Things' });
    expect(within(list).getAllByRole('button')).toHaveLength(9);

    const [search] = await user.sdk.query({
      kind: 'input',
      text: 'Search things',
    });
    await user.sdk.act([
      { ref: search!.ref, action: 'setValue', args: ['id-7'] },
    ]);
    expect(within(list).getAllByRole('button')).toEqual([
      within(list).getByRole('button', { name: /Item h/ }),
    ]);
    expect(screen.getByTestId('entity-list-result-line').textContent).toContain(
      'Showing 1 of 9',
    );

    await user.click(input);
    await user.keyboard('{Escape}');
    expect(document.activeElement).toBe(input);
    expect(within(list).getAllByRole('button')).toHaveLength(9);
    expect(screen.queryByTestId('entity-list-result-line')).toBeNull();
    expect(onViewChange.mock.calls).toEqual([[{ q: 'id-7' }], [{ q: '' }]]);
    expect(user.sdk.snapshot()).toContainEqual(
      expect.objectContaining({ ref: search!.ref, value: '' }),
    );
  });

  test('filters are named radio groups, and each chip removes its own filter', async () => {
    const remove = vi.fn();
    const change = vi.fn();
    const user = createSdkUser();
    render(
      <EntityToolbar
        entity="upstream"
        query=""
        onSearch={vi.fn()}
        activeFilters={[
          { label: 'Off', onRemove: vi.fn() },
          { label: 'Subscription', onRemove: remove },
        ]}
        sort={{
          value: 'name',
          label: 'Name',
          options: [
            { id: 'name', label: 'Name' },
            { id: 'usage', label: 'Usage' },
          ],
          onChange: change,
        }}
      >
        <EntityFilter
          title="Status"
          value="all"
          options={[
            { id: 'all', label: 'Any' },
            { id: 'disabled', label: 'Off' },
          ]}
          onChange={vi.fn()}
        />
      </EntityToolbar>,
    );
    const trigger = screen.getByRole('button', { name: 'Filter' });
    await user.click(trigger);
    const group = await screen.findByRole('radiogroup', { name: 'Status' });
    expect(
      within(group).getByRole('radio', { name: 'Any', checked: true }),
    ).toBeDefined();
    await user.keyboard('{Escape}');

    await user.click(
      screen.getByRole('button', { name: 'Clear filter: Subscription' }),
    );
    expect(remove).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(trigger);

    await user.click(screen.getByRole('button', { name: /^Sort/ }));
    await user.click(await screen.findByRole('radio', { name: 'Usage' }));
    expect(change).toHaveBeenCalledExactlyOnceWith('usage');
    await waitFor(() => expect(screen.queryByRole('radiogroup')).toBeNull());
  });

  test('from the search, Down enters the rows and Enter opens the first one', async () => {
    const user = createSdkUser();
    const { onSelect } = renderList(
      items(9),
      { q: '', filter: 'all', sort: 'name' },
      'id-0',
    );
    const input = screen.getByRole('searchbox');
    await user.type(input, 'item c');
    await user.keyboard('{Enter}');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith('id-2');
    input.focus();
    await user.keyboard('{ArrowDown}');
    expect(document.activeElement?.getAttribute('data-entity-id')).toBe('id-2');
  });

  test('the list is one tab stop, on the selected row', () => {
    renderList(items(3), { q: '', filter: 'all', sort: 'name' }, 'id-1');
    const rows = screen.getAllByRole('button');
    expect(rows.map((row) => row.tabIndex)).toEqual([-1, 0, -1]);
    expect(rows.map((row) => row.getAttribute('aria-current'))).toEqual([
      null,
      'true',
      null,
    ]);
  });

  test('arrows move focus between rows without opening one; Enter opens it', async () => {
    const user = createSdkUser();
    const { onSelect } = renderList(
      items(3),
      { q: '', filter: 'all', sort: 'name' },
      'id-1',
    );
    const [first, second, third] = screen.getAllByRole('button');
    second?.focus();
    for (const [key, focused] of [
      ['{ArrowDown}', third],
      ['{ArrowDown}', third],
      ['{Home}', first],
      ['{ArrowUp}', first],
      ['{End}', third],
    ] as const) {
      await user.keyboard(key);
      expect(document.activeElement).toBe(focused);
    }
    expect(onSelect).not.toHaveBeenCalled();
    await user.keyboard('{Enter}');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith('id-2');
  });

  test('keeps the open row in view while rows grow, until the reader scrolls', () => {
    let grow = () => {};
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          grow = callback;
        }
        observe() {}
        disconnect() {
          grow = () => {};
        }
      },
    );
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    renderList(items(9), { q: '', filter: 'all', sort: 'name' }, 'id-8');
    expect(scroll).toHaveBeenCalledTimes(1);
    grow();
    expect(scroll).toHaveBeenCalledTimes(2);
    fireEvent.wheel(screen.getByRole('list', { name: 'Things' }));
    grow();
    expect(scroll).toHaveBeenCalledTimes(2);
  });

  test('counts one item in the singular', () => {
    render(
      <EntityList<Item, F, S>
        title="Things"
        noun="things"
        action={null}
        loading={false}
        totalCount={1}
        result={{ visible: items(1), narrowed: false, toolbar: true }}
        toolbar={{
          view: { q: '', filter: 'all', sort: 'name' },
          filterOptions: [],
          sortOptions: [],
          onViewChange: vi.fn(),
          onClear: vi.fn(),
        }}
        toolbarSlot={
          <EntityToolbar
            entity="upstream"
            query=""
            onSearch={vi.fn()}
            activeFilters={[]}
            sort={{
              value: 'name',
              label: 'Name',
              options: [],
              onChange: vi.fn(),
            }}
          >
            {null}
          </EntityToolbar>
        }
        getId={(item) => item.id}
        renderRow={(item) => ({ name: item.name })}
        selectedId={undefined}
        onSelect={vi.fn()}
        empty={null}
        skeletonTestId="thing-skeleton"
      />,
    );
    expect(screen.getByTestId('entity-list-result-line').textContent).toBe(
      '1 thing',
    );
  });

  test('a focused row that a reload removes hands focus to the next one', async () => {
    const list = (all: Item[]) => (
      <EntityList<Item, F, S>
        title="Things"
        noun="things"
        action={null}
        loading={false}
        totalCount={all.length}
        result={{ visible: all, narrowed: false, toolbar: false }}
        toolbar={{
          view: { q: '', filter: 'all', sort: 'name' },
          filterOptions: [],
          sortOptions: [],
          onViewChange: vi.fn(),
          onClear: vi.fn(),
        }}
        getId={(item) => item.id}
        renderRow={(item) => ({ name: item.name })}
        selectedId={undefined}
        onSelect={vi.fn()}
        empty={null}
        skeletonTestId="thing-skeleton"
      />
    );
    const all = items(3);
    const { rerender } = render(list(all));
    act(() => screen.getByRole('button', { name: /Item b/ }).focus());
    rerender(list(all.filter((item) => item.id !== 'id-1')));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('data-entity-id')).toBe(
        'id-2',
      ),
    );
  });
});
