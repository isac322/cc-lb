import { act, fireEvent, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { renderRouted } from '../../lib/test-utils/routed';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import type { RequestEventsFeedState } from '../../lib/useRequestEventsFeed';
import { liveStatus, RequestEventsFeed } from './RequestEventsFeed';

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

const event = (at: number, status = 200) =>
  ({
    event_id: `e${at}`,
    request_id: `r${at}`,
    ts: at,
    ts_ms: at * 1000,
    status,
    duration_ms: 10,
    _phase: 'final',
  }) as RequestEventWithPhase;

/** A live, growing feed that shows `rows`, newest first. */
function feedOf(
  rows: RequestEventWithPhase[],
  overrides: Partial<RequestEventsFeedState> = {},
): RequestEventsFeedState {
  return {
    mode: 'infinite',
    rows,
    filteredRows: rows,
    pageRows: rows,
    firstPageEvents: undefined,
    historyFilters: {},
    loading: false,
    isFetching: false,
    error: null,
    page: 0,
    pageCount: 1,
    pageSize: 25,
    visibleCount: 25,
    maxRetained: 500,
    totalRows: rows.length,
    hasMore: false,
    capped: false,
    searchedToMs: null,
    searchingOlder: false,
    searchOlder: vi.fn(),
    loadingNext: false,
    previousPage: vi.fn(),
    nextPage: vi.fn(),
    loadMore: vi.fn(),
    refresh: vi.fn(),
    retry: vi.fn(),
    live: { permanentFailure: false } as RequestEventsFeedState['live'],
    liveEnabled: true,
    tailStatus: 'live',
    statusLabel: 'Live',
    statusColor: 'ok',
    liveFlashIds: new Set(),
    ...overrides,
  };
}

const NAMES = new Map<string, string>();
const ids = () =>
  Array.from(
    document.querySelectorAll<HTMLElement>('[data-request-id]'),
    (row) => row.dataset.requestId,
  );

function show(first: RequestEventsFeedState) {
  const onHeldChange = vi.fn();
  const ui = (feed: RequestEventsFeedState) => (
    <RequestEventsFeed
      feed={feed}
      boxed
      principalNameMap={NAMES}
      onHeldChange={onHeldChange}
    />
  );
  const { rerender } = renderRouted(ui(first));
  const box = screen
    .getByRole('table', { name: 'Requests' })
    .closest('.overflow-y-auto') as HTMLElement;
  return {
    box,
    onHeldChange,
    update: (feed: RequestEventsFeedState) => rerender(ui(feed)),
  };
}

it('lets new requests in while nobody reads', () => {
  const { update } = show(feedOf([event(2), event(1)]));
  update(feedOf([event(3), event(2), event(1)]));
  expect(ids()).toEqual(['e3', 'e2', 'e1']);
});

it('holds the order while someone points at the rows, but updates them', () => {
  const { box, update, onHeldChange } = show(feedOf([event(2), event(1)]));
  fireEvent.pointerMove(box);
  update(feedOf([event(4), event(3), event(2, 500), event(1)]));
  expect(ids()).toEqual(['e2', 'e1']);
  expect(
    document.querySelector('[data-request-id="e2"]')?.textContent,
  ).toContain('500');
  expect(onHeldChange).toHaveBeenLastCalledWith(true);

  fireEvent.pointerLeave(box);
  expect(ids()).toEqual(['e4', 'e3', 'e2', 'e1']);
  expect(onHeldChange).toHaveBeenLastCalledWith(false);
});

it('holds the order for keys, not for focus that comes back to a row', () => {
  const { box, update } = show(feedOf([event(2), event(1)]));
  const row = document.querySelector<HTMLElement>('[data-request-id="e2"]');
  // Closing a detail with Escape puts focus on its row.
  act(() => row?.focus());
  fireEvent.keyUp(row as HTMLElement, { key: 'Escape' });
  update(feedOf([event(3), event(2), event(1)]));
  expect(ids()).toEqual(['e3', 'e2', 'e1']);

  fireEvent.keyUp(row as HTMLElement, { key: 'ArrowDown' });
  update(feedOf([event(4), event(3), event(2), event(1)]));
  expect(ids()).toEqual(['e3', 'e2', 'e1']);
  // The pointer that leaves ends the reading, whatever has focus.
  fireEvent.pointerLeave(box);
  expect(ids()).toEqual(['e4', 'e3', 'e2', 'e1']);
});

it('does not call a feed live whose first read failed', () => {
  const failed = feedOf([], { error: new Error('down') });
  expect(liveStatus(failed, false).label).not.toBe('Live');
  expect(liveStatus(feedOf([event(1)]), false).label).toBe('Live');
});

it('holds the order while scrolled down, until the top or the count is chosen', () => {
  const { box, update } = show(feedOf([event(2), event(1)]));
  box.scrollTop = 200;
  fireEvent.scroll(box);
  update(feedOf([event(3), event(2), event(1)]));
  fireEvent.pointerLeave(box);
  expect(ids()).toEqual(['e2', 'e1']);

  fireEvent.click(screen.getByRole('button', { name: '1 new request, show' }));
  expect(ids()).toEqual(['e3', 'e2', 'e1']);
  expect(box.scrollTop).toBe(0);
});

it('searches older requests only when asked, with or without matches', () => {
  const searchOlder = vi.fn();
  const loadMore = vi.fn();
  const searched = {
    searchedToMs: Date.UTC(2020, 0, 14, 8),
    searchOlder,
    loadMore,
  };
  const { box, update } = show(feedOf([event(2), event(1)], searched));
  expect(screen.getByRole('status').textContent).toMatch(
    /^Searched back to .*2020/,
  );
  expect(screen.queryByText('No older requests')).toBeNull();
  fireEvent.scroll(box);
  expect(searchOlder).not.toHaveBeenCalled();
  expect(loadMore).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole('button', { name: 'Search older' }));
  expect(searchOlder).toHaveBeenCalledOnce();

  update(feedOf([], searched));
  expect(screen.getByRole('status').textContent).toMatch(
    /^No matches since .*2020/,
  );
  expect(screen.queryByText('No requests')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Search older' }));
  expect(searchOlder).toHaveBeenCalledTimes(2);

  update(feedOf([event(2), event(1)]));
  expect(screen.queryByRole('button', { name: 'Search older' })).toBeNull();
  expect(screen.getByText('No older requests')).toBeDefined();
});

it('keeps the rows it has when a refresh fails, and offers a retry', () => {
  const retry = vi.fn();
  show(feedOf([event(1)], { error: new Error('Server is away'), retry }));
  expect(ids()).toEqual(['e1']);
  expect(screen.getByText('Could not refresh requests')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(retry).toHaveBeenCalledOnce();
});

it('keeps how far an empty search got when its continuation fails', () => {
  const searchOlder = vi.fn();
  show(
    feedOf([], {
      error: new Error('Server is away'),
      searchedToMs: Date.UTC(2020, 0, 14, 8),
      searchOlder,
    }),
  );
  expect(screen.getByRole('alert').textContent).toContain('Server is away');
  expect(screen.getByText(/^No matches since/)).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Search older' }));
  expect(searchOlder).toHaveBeenCalledOnce();
});

it('leaves a failed load of older requests to Retry', () => {
  const loadMore = vi.fn();
  const rows = [event(2), event(1)];
  const { update } = show(feedOf(rows, { hasMore: true, loadMore }));
  expect(loadMore).toHaveBeenCalledTimes(1);
  update(feedOf(rows, { hasMore: true, loadMore, loadingNext: true }));
  // The end of the list is still in view when the read fails.
  const retry = vi.fn();
  const failed = { hasMore: true, loadMore, retry, error: new Error('down') };
  update(feedOf(rows, failed));
  expect(loadMore).toHaveBeenCalledTimes(1);

  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(retry).toHaveBeenCalledOnce();
  update(feedOf(rows, { hasMore: true, loadMore }));
  expect(loadMore).toHaveBeenCalledTimes(2);
});
