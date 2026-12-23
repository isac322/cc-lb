import { useId, useMemo } from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { CodeBlock } from '../kit/CopyField';
import { Button } from '../ui/primitives';
import { connectClient } from './clients';
import {
  buildConnectManualSnippets,
  type ConnectGeneratorInput,
} from './connectGenerators';
import type { SetupText } from './useSetupText';

/** What the setup does in words, and every word of it one click away. */
export function SetupSteps({
  input,
  setupText,
  textOpen,
  onTextOpenChange,
}: {
  input: ConnectGeneratorInput;
  setupText: SetupText;
  textOpen: boolean;
  onTextOpenChange: (open: boolean) => void;
}) {
  const { copied, copy } = useCopyButton();
  const textId = useId();
  const sdk = input.client === 'sdk';
  return (
    <div className="flex flex-col items-start gap-4">
      <ol className="flex flex-col gap-2.5">
        {setupText.plan.map((step, index) => (
          <li
            key={`${step.text} ${step.code ?? ''}`}
            className="grid grid-cols-[1.25rem_minmax(0,1fr)] text-body"
          >
            <span aria-hidden="true" className="tabular-nums text-text-faint">
              {index + 1}
            </span>
            <div className="min-w-0 max-w-[70ch]">
              <span className="text-text">{step.text}</span>
              {step.code ? (
                <>
                  {' '}
                  <code className="font-mono text-[0.78125rem] text-text-muted [overflow-wrap:anywhere]">
                    {step.code}
                  </code>
                </>
              ) : null}
              {step.note ? (
                <p className="mt-0.5 text-body-sm text-text-muted">
                  {step.note}
                </p>
              ) : null}
            </div>
          </li>
        ))}
      </ol>
      {sdk ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <p className="text-body text-text-muted">
            A coding agent can do this and add the code.
          </p>
          <Button
            onClick={() =>
              void copy(setupText.prompt, 'Setup prompt').then((ok) => {
                if (!ok) onTextOpenChange(true);
              })
            }
          >
            {copied ? 'Copied' : 'Copy the prompt for it'}
          </Button>
        </div>
      ) : (
        <p className="max-w-[70ch] text-body text-text-muted">
          Any coding agent on the same machine can run it, not only{' '}
          {connectClient(input.client).label}. It reports which files it
          changed.
        </p>
      )}
      <Button
        variant="ghost"
        className="-ml-3"
        aria-expanded={textOpen}
        aria-controls={textOpen ? textId : undefined}
        onClick={() => onTextOpenChange(!textOpen)}
      >
        {textOpen ? 'Hide full text' : 'Show full text'}
      </Button>
      {textOpen ? (
        <div id={textId} className="flex w-full min-w-0 flex-col gap-4">
          <CodeBlock
            // A new text starts folded again.
            key={setupText.exampleId || setupText.label}
            label={setupText.label}
            code={setupText.text}
            maxLines={32}
            wrap
          />
          {sdk ? (
            <CodeBlock
              label="Prompt for a coding agent"
              code={setupText.prompt}
              wrap
            />
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

/** The same setup as commands and file contents, without an agent. */
export function ManualSteps({ input }: { input: ConnectGeneratorInput }) {
  const steps = useMemo(() => buildConnectManualSnippets(input), [input]);
  return (
    <ol className="flex flex-col gap-7">
      {steps.map((step, index) => (
        <li key={step.id} className="flex min-w-0 flex-col gap-2">
          <div className="flex max-w-[70ch] flex-col gap-0.5">
            <h3 className="text-title-card text-text [overflow-wrap:anywhere]">
              {step.title}
            </h3>
            <p className="text-body text-text-muted">{step.subtitle}</p>
          </div>
          <CodeBlock
            label={`Step ${index + 1}, ${step.run ? 'shell command' : 'file contents'}`}
            copyLabel={`Copy step ${index + 1}, ${step.name}`}
            code={step.code}
            wrap
          />
        </li>
      ))}
    </ol>
  );
}
