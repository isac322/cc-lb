import { act } from '@testing-library/react';
import userEvent, { type Options } from '@testing-library/user-event';
import { type AgentStep, createAgent } from '@ui-sdk/core/agent';
import { settle } from '@ui-sdk/core/testing';

// Directed gestures use user-event; semantic actions share the test's agent.
export function createSdkUser(options?: Options) {
  const sdk = createSdkTestAgent();
  return { ...userEvent.setup(options), sdk };
}

export function focusSdk(element: HTMLElement): void {
  act(() => element.focus());
  if (element.ownerDocument.activeElement !== element) {
    throw new Error('The element did not take focus');
  }
}

// SDK settling waits for a timer and animation frames. Use real timers or
// advance the fake clock while the returned promise is pending.
export async function settleSdk(): Promise<void> {
  await act(settle);
}

// Open popups first; the menu check activates an item.
export { checkPattern as checkSdkPattern } from '@ui-sdk/core/testing';

type ReadQuery = {
  text?: string;
  within?: string;
  kind?: string;
  from?: number;
};

let currentSession: SdkTestSession | undefined;

export function startSdkTestSession(): () => void {
  if (currentSession) {
    throw new Error('A UI SDK test session is already active');
  }
  const session = new SdkTestSession();
  currentSession = session;
  return () => {
    try {
      session.finish();
    } finally {
      currentSession = undefined;
    }
  };
}

// Use directly when a test only reads or acts through the SDK.
export function createSdkTestAgent() {
  if (!currentSession) {
    throw new Error('No active UI SDK test session');
  }
  return currentSession.sdk;
}

class SdkTestSession {
  // Without allow, actions requiring confirmation stay blocked.
  private readonly agent = createAgent();

  readonly sdk = {
    snapshot: this.agent.snapshot,
    query: async (input: ReadQuery) => {
      // Do not open closed sections just to read them.
      const result = await this.agent.query({ ...input, closed: false });
      if ('error' in result) throw new Error(`UI SDK query: ${result.error}`);
      return result;
    },
    act: async (steps: AgentStep[]) => {
      // A React act scope can defer the controlled commits the SDK awaits.
      const result = await this.agent.act({ steps });
      if (!result.ok) {
        throw new Error(
          result.error
            ? `UI SDK step ${result.error.step}: ${result.error.message}`
            : 'UI SDK action failed',
        );
      }
      return result;
    },
  };

  finish(): void {
    let kinds: Set<string> | undefined;
    for (const { component, offPage } of this.agent.snapshot()) {
      if (!offPage && component !== 'closed' && component !== 'more') {
        kinds ??= new Set();
        kinds.add(component);
      }
    }
    if (kinds) {
      throw new Error(
        `UI SDK controls remain after cleanup: ${[...kinds].sort().join(', ')}`,
      );
    }
  }
}
