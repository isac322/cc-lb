import { useMemo, useState } from 'react';
import { connectClient } from './clients';
import {
  buildConnectAgentPrompt,
  buildConnectExamples,
  buildConnectHandoverGuide,
  buildConnectPlan,
  type ConnectExample,
  type ConnectPlanStep,
} from './connectGenerators';
import type { ConnectSetup } from './useConnectSetup';

export interface SetupText {
  /** What Copy puts on the clipboard. */
  text: string;
  /** Names `text` above its code block. */
  label: string;
  /** The button that copies it. */
  action: string;
  /** Names it in the toast: "Setup prompt copied". */
  noun: string;
  plan: readonly ConnectPlanStep[];
  /** For a coding agent; the same as `text` except for the SDKs. */
  prompt: string;
  /** The languages to choose from; empty when there is one text. */
  examples: readonly ConnectExample[];
  exampleId: string;
  selectExample: (id: string) => void;
}

/** The generated setup, or null while something is missing or invalid. */
export function useSetupText(setup: ConnectSetup): SetupText | null {
  const [pickedExample, selectExample] = useState('');
  const input = setup.gate === 'ready' ? setup.input : null;
  return useMemo(() => {
    if (!input) return null;
    const prompt = buildConnectAgentPrompt(input);
    const base = {
      plan: buildConnectPlan(input),
      prompt,
      examples: [],
      exampleId: '',
      selectExample,
    };
    if (input.client !== 'sdk') {
      const tool = connectClient(input.client).label;
      return {
        ...base,
        text: prompt,
        label: `${tool} prompt`,
        action: `Copy setup for ${tool}`,
        noun: 'Setup prompt',
      };
    }
    if (input.audience === 'other') {
      return {
        ...base,
        text: buildConnectHandoverGuide(input),
        label: 'Setup guide',
        action: 'Copy setup guide',
        noun: 'Setup guide',
      };
    }
    const examples = buildConnectExamples(input);
    const example =
      examples.find((candidate) => candidate.id === pickedExample) ??
      examples[0];
    return {
      ...base,
      text: example.code,
      label: 'Example',
      action: 'Copy example code',
      noun: 'Example code',
      examples,
      exampleId: example.id,
    };
  }, [input, pickedExample]);
}
