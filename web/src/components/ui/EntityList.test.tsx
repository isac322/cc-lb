import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, test, vi } from 'vitest';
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
    fireEvent.click(screen.getByRole('button', { name: 'Clear filters' }));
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

  test('filter and clear buttons remain usable while URL navigation is pending', async () => {
    const navigation = Promise.withResolvers<void>();
    const change = vi.fn(() => navigation.promise);
    const clear = vi.fn(() => navigation.promise);
    const user = createSdkUser();
    render(
      <EntityToolbar
        entity="upstream"
        query=""
        onSearch={vi.fn()}
        activeLabels={['Subscription']}
        onClear={clear}
        sort={{ value: 'name', label: 'Name', options: [], onChange: vi.fn() }}
      >
        <EntityFilter
          title="Status"
          value="all"
          options={[{ id: 'disabled', label: 'Disabled' }]}
          onChange={change}
        />
      </EntityToolbar>,
    );
    try {
      await user.click(screen.getByRole('button', { name: 'Filter' }));
      const option = await screen.findByRole('button', { name: 'Disabled' });
      await user.click(option);
      expect(option.hasAttribute('aria-busy')).toBe(false);
      await user.click(option);
      expect(change.mock.calls).toEqual([['disabled'], ['disabled']]);
      await user.keyboard('{Escape}');
      const reset = screen.getByRole('button', {
        name: 'Clear active filters',
      });
      await user.click(reset);
      expect(reset.hasAttribute('aria-busy')).toBe(false);
      expect(clear).toHaveBeenCalledOnce();
    } finally {
      navigation.resolve();
    }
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
});
