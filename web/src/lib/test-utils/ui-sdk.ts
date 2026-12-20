import { act } from '@testing-library/react';
import userEvent, { type Options } from '@testing-library/user-event';
import { type AgentStep, createAgent } from '@ui-sdk/core/agent';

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

let currentSession: SdkTestSession | undefined;

export function startSdkTestSession(): () => void {
  if (currentSession) {
    throw new Error('A UI SDK test session is already active');
  }
  const session = new SdkTestSession();
  currentSession = session;
  return () => {
    try {
      let kinds: Set<string> | undefined;
      for (const { component, offPage } of session.snapshot()) {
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
  return currentSession;
}

class SdkTestSession {
  // The default policy rejects actions requiring confirmation.
  private readonly agent = createAgent();
  readonly snapshot = this.agent.snapshot;

  async query(input: Omit<Parameters<typeof this.agent.query>[0], 'closed'>) {
    // SDK discovery of closed sections would open them during a read.
    const result = await this.agent.query({ ...input, closed: false });
    if ('error' in result) throw new Error(`UI SDK query: ${result.error}`);
    return result;
  }

  async act(steps: AgentStep[]) {
    // React act can defer the controlled commits the SDK awaits.
    const result = await this.agent.act({ steps });
    if (!result.ok) {
      throw new Error(
        result.error
          ? `UI SDK step ${result.error.step}: ${result.error.message}`
          : 'UI SDK action failed',
      );
    }
    return result;
  }
}
