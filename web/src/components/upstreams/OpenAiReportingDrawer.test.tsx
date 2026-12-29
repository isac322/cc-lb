import { cleanup, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { renderRouted } from '../../lib/test-utils/routed';
import { OpenAiReportingDrawer } from './OpenAiReportingDrawer';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open(
  props: Partial<Parameters<typeof OpenAiReportingDrawer>[0]> = {},
) {
  const fetchMock = vi.fn(
    async (_url: RequestInfo | URL, _init?: RequestInit) =>
      new Response('{}', { headers: { 'Content-Type': 'application/json' } }),
  );
  vi.stubGlobal('fetch', fetchMock);
  renderRouted(
    <OpenAiReportingDrawer
      open
      onOpenChange={() => {}}
      initialOrgId="org-1"
      initialProjectId={null}
      canBindScope
      isWif={false}
      {...props}
    />,
  );
  return fetchMock;
}

test('Enter saves the key', async () => {
  const fetchMock = open();
  await userEvent.type(
    screen.getByLabelText('OpenAI admin API key'),
    'sk-admin-1{Enter}',
  );
  await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1));
  expect(String(fetchMock.mock.calls[0]?.[0])).toContain('org-1');
});

test('an empty key is told at its field, which takes focus', async () => {
  const fetchMock = open();
  await userEvent.click(
    screen.getByRole('button', { name: 'Save reporting key' }),
  );
  const field = screen.getByLabelText('OpenAI admin API key');
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(fetchMock).not.toHaveBeenCalled();
});

const bound = {
  initialProjectId: 'proj_1',
  upstreamId: 'up-1',
  upstreamSpecRevision: 3,
};

test('emptying the project of a WIF upstream clears it', async () => {
  const fetchMock = open({ ...bound, isWif: true });
  await userEvent.clear(screen.getByLabelText('OpenAI project ID'));
  await userEvent.click(
    screen.getByRole('button', { name: 'Save reporting key' }),
  );
  await waitFor(() => expect(fetchMock).toHaveBeenCalled());
  const [url, init] = fetchMock.mock.calls[0] ?? [];
  expect(String(url)).toContain('/admin/v1/upstreams/up-1');
  expect(JSON.parse(String(init?.body))).toEqual({
    openai_org_id: 'org-1',
    clear_project_id: true,
  });
});

test('the project of a stored key cannot be emptied', async () => {
  const fetchMock = open(bound);
  const field = screen.getByLabelText('OpenAI project ID');
  await userEvent.clear(field);
  await userEvent.type(
    screen.getByLabelText('OpenAI admin API key'),
    'sk-admin-1',
  );
  await userEvent.click(
    screen.getByRole('button', { name: 'Save reporting key' }),
  );
  expect(
    screen.getByText(
      'The project of an API key cannot be removed. Enter a project ID.',
    ),
  ).toBeDefined();
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(fetchMock).not.toHaveBeenCalled();
});

test('another project of a stored key is sent', async () => {
  const fetchMock = open(bound);
  const field = screen.getByLabelText('OpenAI project ID');
  await userEvent.clear(field);
  await userEvent.type(field, 'proj_2{Enter}');
  await waitFor(() => expect(fetchMock).toHaveBeenCalled());
  expect(JSON.parse(String(fetchMock.mock.calls[0]?.[1]?.body))).toEqual({
    openai_org_id: 'org-1',
    project_id: 'proj_2',
  });
});
