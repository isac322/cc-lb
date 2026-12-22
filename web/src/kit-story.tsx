
import '@fontsource-variable/hanken-grotesk';
import '@fontsource-variable/geist-mono';
import './index.css';
import { QueryClientProvider } from '@tanstack/react-query';
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider, useNavigate } from '@tanstack/react-router';
import { Copy, FileClock, Power, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Toaster } from 'sonner';
import { AuthRequiredGate } from './components/AuthRequiredGate';
import { CodeBlock, CopyField } from './components/kit/CopyField';
import { DirtyGuardDialog, useDirtyGuard } from './components/kit/DirtyGuard';
import { FilterBar, type FilterValue } from './components/kit/FilterBar';
import { HistoryStrips } from './components/kit/HistoryStrips';
import { ImpactDialog } from './components/kit/ImpactDialog';
import { Inspector, InspectorGroup } from './components/kit/Inspector';
import { LimitList, LimitsTable } from './components/kit/LimitsTable';
import { NeedsActionTray } from './components/kit/NeedsActionTray';
import { OverflowMenu } from './components/kit/OverflowMenu';
import { PoolStrip } from './components/kit/PoolStrip';
import { RangeControl, type RangeValue } from './components/kit/RangeControl';
import { StatusSentence, upstreamStatusParts } from './components/kit/StatusSentence';
import { StepList } from './components/kit/StepList';
import { undoToast } from './components/kit/undoToast';
import { ValueRow } from './components/kit/ValueRow';
import { Button, Drawer, INPUT_CLASS, Section } from './components/ui/primitives';
import { PreviewProvider, validatePreviewSearch } from './lib/previewControls';
import { usePoolHistory, useUpstreamHistory } from './lib/hooks/useLimitHistory';
import { UpstreamStatesProvider, useUpstreamStates } from './lib/hooks/useUpstreamStates';
import { usePrincipals, useSubscriptionQuotaPoolHistory } from './lib/queries';
import { queryClient } from './lib/queryClient';
import { initTheme } from './lib/theme';
initTheme();
const P = [{ value: '1h', label: '1h' }, { value: '6h', label: '6h' }, { value: '24h', label: '24h' }, { value: '7d', label: '7d' }] as const;
function Quota() {
  const { needsAction, byId } = useUpstreamStates();
  const [mode, setMode] = useState<'closest' | 'all'>('closest');
  const [range, setRange] = useState<any>('7d');
  const [ex, setEx] = useState(false);
  const pool = usePoolHistory(range);
  const subs = [...byId.values()].filter((s) => s.limits.length > 0 || s.upstream.kind.endsWith('oauth'));
  const first = subs.find((s) => s.closest?.verdict.nearLimit) ?? subs[0];
  return (<>
    <div className="flex justify-end"><RangeControl value={range} onChange={setRange} presets={P} /></div>
    <NeedsActionTray states={needsAction} />
    <PoolStrip pools={pool.pools} rangeLabel={`last ${range}`} expanded={ex} onExpandedChange={setEx} onRetry={pool.refetch} />
    <LimitsTable states={subs} mode={mode} onModeChange={setMode} />
    {first ? <Detail id={first.upstream.id} range={range} /> : null}
  </>);
}
function Detail({ id, range }: any) {
  const state = useUpstreamStates().byId.get(id)!;
  const h = useUpstreamHistory(id, range);
  const oa = useSubscriptionQuotaPoolHistory({ provider: 'openai', windows: '5h,7d', rangeSecs: 604800, projection: 'overview', enabled: true } as any);
  const c = oa.data?.credits;
  const credits = c ? { label: 'Credit balance', points: c.series.map((p: any) => ({ at: p.at_unix_millis / 1000, value: p.balance == null ? null : Number(p.balance), text: p.balance })), note: 'Balances belong to separate accounts and are not transferable.' } : null;
  return (<div className="flex flex-col gap-6" data-shot="detail">
    <div><h2 className="text-title-page">{state.upstream.name}</h2><StatusSentence className="mt-1" parts={[{ text: 'Serving 14 principals.' }, ...upstreamStatusParts(state)]} /></div>
    <Section title="Limits"><LimitList limits={state.limits} label="Limits" /></Section>
    <Section title="History"><HistoryStrips series={h.series} range={h} ariaLabel="History" credits={credits} /></Section>
  </div>);
}
function Controls() {
  const [range, setRange] = useState<RangeValue<string>>('1h');
  const [v, setV] = useState<FilterValue[]>([{ field: 'status', value: 'error', label: 'Errors only' }]);
  const { byId } = useUpstreamStates();
  const principals = usePrincipals();
  const fields = [
    { id: 'principal_id', label: 'Principal', description: 'Who sent the request', options: (principals.data?.principals ?? []).map((p: any) => ({ value: p.id, label: p.name })) },
    { id: 'upstream_id', label: 'Upstream', description: 'Where it was sent', options: [...byId.values()].map((s) => ({ value: s.upstream.id, label: s.upstream.name })) },
    { id: 'model', label: 'Model', description: 'Any part of a model name', free: true },
    { id: 'status', label: 'Status', description: 'Outcome of the request', options: [{ value: 'error', label: 'Errors only' }, { value: '2xx', label: 'Succeeded', hint: '2xx' }, { value: '4xx', label: 'Rejected', hint: '4xx' }, { value: '5xx', label: 'Failed', hint: '5xx' }] },
    { id: 'request', label: 'Request ID', description: 'Paste the full ID', parse: (t: string) => (/^[0-9a-f-]{36}$/.test(t) ? { value: t, label: t } : null) },
  ];
  const [edit, setEdit] = useState(false);
  const [url, setUrl] = useState('https://llm.example.com');
  const [sel, setSel] = useState<number | null>(null);
  const [impact, setImpact] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const [draft, setDraft] = useState('');
  const guard = useDirtyGuard({ dirty: draft !== '', onDiscard: () => setDraft('') });
  const nav = useNavigate();
  return (<>
    <FilterBar fields={fields} value={v} onChange={setV} placeholder="Filter, or paste a request or session ID" trailing={<RangeControl value={range} onChange={setRange} presets={[...P, { value: 'all', label: 'All' }]} allowCustom />} />
    <Inspector ariaLabel="Request details" open={sel !== null} onClose={() => setSel(null)} title={<span className="text-danger-text">Rate limited</span>} meta="429" onStep={(d) => setSel((s) => Math.max(0, Math.min(4, (s ?? 0) + d)))}
      content={<><p className="text-body text-text-muted">{`Row ${sel}. Anthropic refused this request.`}</p><div className="mt-3 flex gap-2"><Button variant="primary">Open upstream limits</Button><Button variant="ghost">Copy link</Button></div><div className="mt-4"><InspectorGroup title="Timing" summary="0.8 s, first byte 0.7 s">Detail of timing</InspectorGroup><InspectorGroup title="Session and client" summary="041b9e, Claude Code">x</InspectorGroup></div></>}>
      {[0, 1, 2, 3, 4].map((i) => <button key={i} type="button" className="block h-10 w-full border-b border-subtle text-left" onClick={() => setSel(i)}>{`Request row ${i}`}</button>)}
    </Inspector>
    <div>
      <ValueRow label="Public proxy URL" value={url} note={edit ? 'was https://llm.example.com' : undefined} editLabel="Edit public proxy URL" onEdit={() => setEdit(true)} help="Clients reach cc-lb at this address." details={<Button variant="ghost" className="self-start -ml-3" onClick={() => setEdit(false)}>Close</Button>} editor={edit ? <input className={INPUT_CLASS} value={url} onChange={(e) => setUrl(e.target.value)} aria-label="URL" /> : undefined} />
      <ValueRow label="Upstream connect timeout" value="30 seconds" note="default" editLabel="Edit upstream connect timeout" onEdit={() => {}} />
      <ValueRow label="Metrics address" value="127.0.0.1:18846" editLabel="Edit metrics address" onEdit={() => {}} disabledReason="Set by an environment variable" details={<span>CC_LB_METRICS_ADDR</span>} />
    </div>
    <StepList current="b" onSelect={() => {}} steps={[{ id: 'a', label: 'Provider', summary: 'Anthropic' }, { id: 'b', label: 'Sign in' }, { id: 'c', label: 'Name and check' }]} />
    <CopyField label="Anthropic address" value="https://llm.example.com/anthropic" />
    <CodeBlock label="What it will do" code={Array.from({ length: 30 }, (_, i) => `export CC_LB_LINE_${i}="https://llm.example.com/some/very/long/path/that/scrolls/sideways/${i}/and/more"`).join('\n')} />
    <div className="flex flex-wrap gap-2">
      <OverflowMenu label="More actions for claude-max" items={[{ id: 'c', label: 'Copy ID', icon: <Copy />, onSelect: () => {} }, { id: 'a', label: 'View in Audit', icon: <FileClock />, to: { to: '/audit' } as any }, { id: 'o', label: 'Turn off', icon: <Power />, disabledReason: 'You need upstream write access', onSelect: () => {} }, { id: 'd', label: 'Delete', icon: <Trash2 />, tone: 'danger', onSelect: () => setImpact(true) }]} />
      <Button onClick={() => undoToast({ message: 'Turned off warm-up for claude-max', onUndo: () => {} })}>Toast</Button>
      <Button onClick={() => setDrawer(true)}>Drawer</Button>
      <Button onClick={() => setImpact(true)}>Impact</Button>
    </div>
    <ImpactDialog open={impact} title="Delete claude-max-platform?" stops={['14 principals sent 2,310 requests through it in 24 hours. They move to 3 other upstreams.', 'ci-code-review can use only this upstream and will be refused.']} lost={['The saved sign-in and its quota history.']} alternative={{ label: 'Turn off instead', description: 'Turning it off stops traffic and keeps everything.', onSelect: () => setImpact(false) }} confirmLabel="Delete claude-max-platform" requireCheck="I understand ci-code-review stops working" onConfirm={() => {}} onCancel={() => setImpact(false)} />
    <Drawer open={drawer} width="md" title="Edit" onOpenChange={(o) => { if (!o) guard.guardClose(() => setDrawer(false)); }}><div className="p-4"><input className={INPUT_CLASS} aria-label="Draft" value={draft} onChange={(e) => setDraft(e.target.value)} /><Button onClick={() => void nav({ to: '/logs' })}>Leave route</Button></div></Drawer>
    <DirtyGuardDialog guard={guard} subject="claude-max-platform" />
  </>);
}
const which = new URLSearchParams(location.search).get('s') ?? 'quota';
const root = createRootRoute({ validateSearch: validatePreviewSearch, component: () => (<AuthRequiredGate><PreviewProvider><UpstreamStatesProvider><Outlet /></UpstreamStatesProvider></PreviewProvider></AuthRequiredGate>) });
const Page = () => <main className="mx-auto flex min-h-screen max-w-[1240px] flex-col gap-8 bg-bg p-4 text-text md:p-7">{which === 'quota' ? <Quota /> : <Controls />}</main>;
const mk = (path: string, component: any) => createRoute({ getParentRoute: () => root, path, component });
const router = createRouter({ routeTree: root.addChildren([mk('/', Page), mk('/logs', () => <p>Logs route</p>), mk('/audit', () => <p>Audit route</p>), mk('/upstreams', () => <p>Upstreams route</p>), mk('/providers/$provider', () => <p>Provider</p>)]) as any, context: { queryClient } as any, history: createMemoryHistory() });
createRoot(document.getElementById('root')!).render(<QueryClientProvider client={queryClient}><RouterProvider router={router as any} /><Toaster position="bottom-right" /></QueryClientProvider>);
