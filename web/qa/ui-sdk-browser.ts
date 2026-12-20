import type { BrowserContext, Page } from '@playwright/test';
import { type AgentComponent, createAgent } from '@ui-sdk/core/agent';
import type { ObservedChange } from '@ui-sdk/core/observe';

export const UI_SDK_QA_OUT_DIR = 'node_modules/.cache/cc-lb-ui-sdk-qa';

type Primitive = string | number | boolean | null;

export type UiSdkTarget = {
  component?: string;
  label?: string;
  ref?: string;
  selectedLabel?: string;
  /** Match state in the browser without returning the current value. */
  state?: Record<string, Primitive>;
};

export type UiSdkControl = {
  ref: string;
  component: string;
  actions: string[];
  open?: boolean;
  checked?: boolean;
  disabled?: boolean;
};

export type UiSdkObservation = Record<string, number>;

export type UiSdkAction = {
  target: UiSdkTarget;
  action: string;
  /** Test fixture values only, never credentials. */
  args?: unknown[];
};

export type UiSdkActionResult =
  | { ok: true }
  | { ok: false; reason: 'unavailable' | 'ambiguous-target' | 'action-refused' };

type UiSdkChange = Pick<ObservedChange, 'ref' | 'component' | 'key' | 'source' | 'reason'>;

type BrowserBridge = {
  observe(): UiSdkObservation;
  changes(): UiSdkChange[];
  read(target: UiSdkTarget): Promise<UiSdkControl[]>;
  act(input: UiSdkAction): Promise<UiSdkActionResult>;
};

type BridgeWindow = Window & {
  __ccLbQaUiSdk?: BrowserBridge;
  __ccLbQaUiSdkReport?: (counts: UiSdkObservation) => Promise<void>;
};

/** The QA build calls this before React mounts the real SDK components. */
export function startUiSdkBrowser() {
  const browser = window as BridgeWindow;
  if (browser.__ccLbQaUiSdk) return;

  let allowed: { ref: string; action: string } | undefined;
  const agent = createAgent({
    allow: (step) =>
      allowed !== undefined && !step.confirm && step.ref === allowed.ref && step.action === allowed.action,
  });
  // Only mounted registry entries are evidence. SDK overflow and closed-section
  // summaries have no c-prefixed ref; off-page entries are historical.
  const mounted = ({ ref, component, offPage }: AgentComponent) =>
    /^c\d+$/.test(ref) && /^[a-z][a-z0-9-]*$/.test(component) && !offPage;
  const find = async ({ component, label, ref, selectedLabel, state }: UiSdkTarget) => {
    // Filtering with query avoids snapshot's total-page limit. Never ask it to
    // inspect closed sections: that mode opens components as it searches.
    const candidates = component || label
      ? await agent.query({ kind: component, closed: false, text: label })
      : agent.snapshot();
    if (!Array.isArray(candidates)) return [];
    return candidates.filter((control) =>
      mounted(control) &&
      (component === undefined || control.component === component) &&
      (label === undefined || control.label === label) &&
      (ref === undefined || control.ref === ref) &&
      (selectedLabel === undefined || control.items?.some((item) =>
        item.value === control.value && item.label === selectedLabel,
      )) &&
      Object.entries(state ?? {}).every(([name, value]) => Object.is(control[name], value)),
    );
  };
  // Keep only SDK metadata for this document. Labels, values and row text may
  // contain credentials and must never reach a test report.
  const changes: UiSdkChange[] = [];
  agent.subscribe(({ ref, component, key, source, reason }) => {
    if (changes.length === 100) changes.shift();
    changes.push({ ref, component, key, source, reason });
  });
  const bridge: BrowserBridge = {
    changes: () => changes.slice(),
    observe() {
      const counts: UiSdkObservation = Object.create(null);
      for (const control of agent.snapshot()) {
        if (!mounted(control)) continue;
        const { component } = control;
        counts[component] = (counts[component] ?? 0) + 1;
      }
      return counts;
    },
    async read(target) {
      return (await find(target)).map((control) => {
        // No labels, values, rows, item names, or SDK diagnostics leave the page.
        const result: UiSdkControl = {
          ref: control.ref,
          component: control.component,
          actions: control.actions,
        };
        for (const name of ['open', 'checked', 'disabled'] as const) {
          if (typeof control[name] === 'boolean') result[name] = control[name];
        }
        return result;
      });
    },
    async act({ target, action, args }) {
      if (allowed || (!target.ref && !target.label)) return { ok: false, reason: 'action-refused' };
      const found = await find(target);
      if (found.length !== 1) return { ok: false, reason: 'ambiguous-target' };
      const [control] = found;
      if (allowed || !control.actions.includes(action) || control.confirm) {
        return { ok: false, reason: 'action-refused' };
      }
      const { ref } = control;
      allowed = { ref, action };
      try {
        const result = await agent.act({ steps: [{ ref, action, args }] });
        return result.ok ? { ok: true } : { ok: false, reason: 'action-refused' };
      } catch {
        return { ok: false, reason: 'action-refused' };
      } finally {
        allowed = undefined;
      }
    },
  };
  browser.__ccLbQaUiSdk = bridge;

  // Bind only contexts requesting automatic evidence. A standalone probe can
  // read on demand without observing DOM changes or affecting the HTTP cache.
  const publish = browser.__ccLbQaUiSdkReport;
  if (!publish) return;
  let rendered: string | undefined;
  let scheduled = false;
  const sample = () => {
    if (location.pathname === rendered) return;
    const counts = bridge.observe();
    if (Object.keys(counts).length === 0) return;
    rendered = location.pathname;
    void publish(counts).catch(() => {});
  };
  const schedule = () => {
    if (scheduled || location.pathname === rendered) return;
    scheduled = true;
    requestAnimationFrame(() => {
      scheduled = false;
      sample();
    });
  };
  new MutationObserver(schedule).observe(document, { subtree: true, childList: true });
  browser.addEventListener('pagehide', sample);
  schedule();
}

const installed = new WeakMap<BrowserContext, Promise<Map<Page, UiSdkObservation[]>>>();

/** Collect per-route SDK observations without intercepting requests. Install before navigation. */
export function installUiSdkBrowser(context: BrowserContext) {
  let installation = installed.get(context);
  if (!installation) {
    const observations = new Map<Page, UiSdkObservation[]>();
    installation = context.exposeBinding('__ccLbQaUiSdkReport', ({ page, frame }, counts: UiSdkObservation) => {
      if (frame !== page.mainFrame()) return;
      const safeCounts = Object.fromEntries(Object.entries(counts).filter(([name, count]) =>
        /^[a-z][a-z0-9-]*$/.test(name) && Number.isSafeInteger(count) && count > 0,
      ));
      const snapshots = observations.get(page);
      if (snapshots) snapshots.push(safeCounts);
      else observations.set(page, [safeCounts]);
    }).then(() => observations);
    installed.set(context, installation);
  }
  return installation;
}

/** SDK reads complement Playwright's DOM, keyboard, accessibility and visual assertions. */
export function uiSdkFor(page: Page) {
  return {
    available: () => page.evaluate(() => Boolean((window as BridgeWindow).__ccLbQaUiSdk)),
    changes: () => page.evaluate(() => (window as BridgeWindow).__ccLbQaUiSdk?.changes() ?? []),
    observe: () => page.evaluate(() => (window as BridgeWindow).__ccLbQaUiSdk?.observe() ?? {}),
    read: (target: UiSdkTarget) => page.evaluate((selector) => {
      return (window as BridgeWindow).__ccLbQaUiSdk?.read(selector) ?? [];
    }, target),
    act: (input: UiSdkAction) => page.evaluate(async (request): Promise<UiSdkActionResult> => {
      return (window as BridgeWindow).__ccLbQaUiSdk?.act(request) ?? { ok: false, reason: 'unavailable' };
    }, input),
  };
}
