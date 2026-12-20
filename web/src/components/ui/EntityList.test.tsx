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

function setViewport(desktop: boolean) {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    value: vi.fn().mockReturnValue({ matches: desktop }),
  });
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
    setViewport(true);
    renderList(items(3), { q: '', filter: 'all', sort: 'name' });
    expect(screen.queryByTestId('entity-list-search')).toBeNull();
    expect(screen.queryByTestId('entity-list-result-line')).toBeNull();
  });

  test('shows the result line and a distinct no-match state when narrowed', () => {
    setViewport(true);
    const { onClear } = renderList(items(9), {
      q: 'nope',
      filter: 'all',
      sort: 'name',
    });
    expect(screen.getByTestId('entity-list-result-line').textContent).toContain(
      'Showing 0 of 9',
    );
    expect(screen.getByText('No things match "nope"')).toBeDefined();
    expect(screen.queryByText('Nothing yet')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Clear filters' }));
    expect(onClear).toHaveBeenCalledTimes(1);
  });

  test('searches through the SDK and restores rows on Escape', async () => {
    setViewport(true);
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

  test('the list is one tab stop and marks the selected row', () => {
    setViewport(true);
    renderList(items(3), { q: '', filter: 'all', sort: 'name' }, 'id-1');
    const list = screen.getByRole('list', { name: 'Things' });
    expect(list.tabIndex).toBe(0);
    const rows = screen.getAllByRole('button');
    for (const row of rows) expect(row.tabIndex).toBe(-1);
    const selected = rows.find((row) => row.getAttribute('aria-current'));
    expect(selected?.textContent).toContain('Item b');
    expect(selected?.getAttribute('aria-current')).toBe('true');
  });

  test('arrow keys move the selection from md, clamped at the ends', () => {
    setViewport(true);
    const { onSelect } = renderList(
      items(3),
      { q: '', filter: 'all', sort: 'name' },
      'id-1',
    );
    const list = screen.getByRole('list', { name: 'Things' });
    fireEvent.keyDown(list, { key: 'ArrowDown' });
    expect(onSelect).toHaveBeenLastCalledWith('id-2');
    fireEvent.keyDown(list, { key: 'Home' });
    expect(onSelect).toHaveBeenLastCalledWith('id-0');
    fireEvent.keyDown(list, { key: 'End' });
    expect(onSelect).toHaveBeenLastCalledWith('id-2');
  });

  test('the mobile list still scrolls to keyed rows across highlight changes', async () => {
    setViewport(false);
    const user = createSdkUser();
    const { onSelect } = renderList(items(3), {
      q: '',
      filter: 'all',
      sort: 'name',
    });
    const list = screen.getByRole('list', { name: 'Things' });
    const [first, second] = within(list).getAllByRole('button');
    first.scrollIntoView = vi.fn();
    second.scrollIntoView = vi.fn();

    fireEvent.keyDown(list, { key: 'ArrowDown' });
    fireEvent.keyDown(list, { key: 'ArrowDown' });

    expect(first.scrollIntoView).toHaveBeenCalledExactlyOnceWith({
      block: 'nearest',
    });
    expect(second.scrollIntoView).toHaveBeenCalledExactlyOnceWith({
      block: 'nearest',
    });
    expect(onSelect).not.toHaveBeenCalled();
    await user.click(second);
    expect(onSelect).toHaveBeenCalledExactlyOnceWith('id-1');
  });

  test('on phones arrows only highlight and Enter opens the detail', () => {
    setViewport(false);
    const { onSelect } = renderList(items(3), {
      q: '',
      filter: 'all',
      sort: 'name',
    });
    const list = screen.getByRole('list', { name: 'Things' });
    fireEvent.keyDown(list, { key: 'ArrowDown' });
    fireEvent.keyDown(list, { key: 'ArrowDown' });
    expect(onSelect).not.toHaveBeenCalled();
    fireEvent.keyDown(list, { key: 'Enter' });
    expect(onSelect).toHaveBeenCalledWith('id-1');
  });
});
