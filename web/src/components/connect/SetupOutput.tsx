import { Check, Copy, TriangleAlert } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { isLoopbackHostname } from '../federation/setupGenerators';
import { CodeBlock } from '../kit/CopyField';
import { Button, SegmentedControl, ToggleSwitch } from '../ui/primitives';
import { connectClient } from './clients';
import {
  buildConnectAgentPrompt,
  buildConnectExamples,
  buildConnectHandoverGuide,
  buildConnectManualSnippets,
  buildConnectPlan,
  type ConnectGeneratorInput,
  type ConnectPlanStep,
} from './connectGenerators';
import type { ConnectSetup } from './useConnectSetup';

function PlanList({ steps }: { steps: readonly ConnectPlanStep[] }) {
  return (
    <ol className="flex flex-col gap-2.5">
      {steps.map((step, index) => (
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
              <p className="mt-0.5 text-body-sm text-text-muted">{step.note}</p>
            ) : null}
          </div>
        </li>
      ))}
    </ol>
  );
}

function ManualSteps({ input }: { input: ConnectGeneratorInput }) {
  // The check has its own section right below.
  const steps = useMemo(
    () =>
      buildConnectManualSnippets(input).filter(
        (step) => step.id !== 'verify-zero-token',
      ),
    [input],
  );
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
      <li className="text-title-card text-text">
        {steps.length + 1}. Run the connection check below
      </li>
    </ol>
  );
}

function hostIsThisMachine(origin: string): boolean {
  return URL.canParse(origin) && isLoopbackHostname(new URL(origin).hostname);
}

/** The setup: copy it first, then what it does, then every word of it. */
export function SetupOutput({
  setup,
  showText = false,
}: {
  setup: ConnectSetup;
  /** The workbench keeps the full text in view. */
  showText?: boolean;
}) {
  const { input } = setup;
  const tool = connectClient(setup.client).label;
  const sdk = setup.client === 'sdk';
  const other = setup.audience === 'other';
  const { copied, copy } = useCopyButton();
  const { copied: promptCopied, copy: copyPrompt } = useCopyButton();
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const [byHand, setByHand] = useState(false);
  const [textOpen, setTextOpen] = useState(false);
  const [exampleId, setExampleId] = useState('');
  const panelId = useId();
  const replacesId = useId();
  const textId = useId();

  const prompt = useMemo(() => buildConnectAgentPrompt(input), [input]);
  const plan = useMemo(() => buildConnectPlan(input), [input]);
  const replaces = plan
    .map((step) => step.replaces)
    .filter((line) => line !== undefined);
  const examples = useMemo(
    () => (sdk ? buildConnectExamples(input) : []),
    [sdk, input],
  );
  const guide = useMemo(
    () => (sdk && other ? buildConnectHandoverGuide(input) : null),
    [sdk, other, input],
  );
  const example =
    examples.find((candidate) => candidate.id === exampleId) ?? examples[0];

  const text = guide ?? example?.code ?? prompt;
  const noun = guide
    ? 'Setup guide'
    : example
      ? 'Example code'
      : 'Setup prompt';
  const action = guide
    ? 'Copy setup guide'
    : example
      ? 'Copy example code'
      : `Copy setup for ${tool}`;
  const textLabel = guide
    ? 'Setup guide'
    : example
      ? 'Example'
      : `${tool} prompt`;
  const justCopied = copied && copiedText === text;
  // Code is what an SDK reader came for, so it needs no extra click.
  const textShown = showText || textOpen || (sdk && !other);

  return (
    <div className="flex flex-col gap-5">
      {replaces.length > 0 ? (
        <div
          id={replacesId}
          className="-mb-2 flex max-w-[85ch] items-start gap-2 text-body text-text"
        >
          <TriangleAlert
            aria-hidden="true"
            strokeWidth={1.75}
            className="mt-0.5 size-4 shrink-0 text-warn-text"
          />
          <p className="min-w-0 text-balance">{replaces.join(' ')}</p>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <Button
          variant="primary"
          aria-describedby={replaces.length > 0 ? replacesId : undefined}
          className="h-auto! min-h-10 whitespace-normal! px-4.5 py-2 max-sm:w-full"
          iconLeft={
            justCopied ? (
              <Check aria-hidden="true" strokeWidth={1.75} />
            ) : (
              <Copy aria-hidden="true" strokeWidth={1.75} />
            )
          }
          onClick={() => {
            void copy(text, noun).then((ok) => {
              if (ok) setCopiedText(text);
              // No clipboard here: show the text so it can be selected.
              else setTextOpen(true);
            });
          }}
        >
          {justCopied ? 'Copied' : action}
        </Button>
        <Button
          variant="ghost"
          className="max-sm:-ml-3"
          aria-expanded={byHand}
          aria-controls={panelId}
          onClick={() => setByHand((value) => !value)}
        >
          {byHand ? 'Back to the summary' : 'Set it up by hand instead'}
        </Button>
        <div className="sm:ml-auto">
          <ToggleSwitch
            variant="compact"
            label="For someone else"
            checked={other}
            onChange={(event) =>
              setup.setAudience(event.target.checked ? 'other' : 'self')
            }
          />
        </div>
      </div>

      {other ? (
        <p className="max-w-[70ch] text-body text-text-muted">
          The text is written for a developer without access to this console.
          {setup.authKind === 'static'
            ? ' It contains no key: send that separately, through a password manager or another private channel.'
            : ' It contains no secrets.'}
          {hostIsThisMachine(input.proxyOrigin) ? (
            <span className="text-warn-text">
              {' '}
              {input.proxyOrigin} only works on this machine. Change the public
              proxy URL to one they can reach.
            </span>
          ) : null}
        </p>
      ) : null}

      <div id={panelId}>
        {byHand ? (
          <ManualSteps input={input} />
        ) : (
          <div className="flex flex-col gap-4">
            <section className="surface-raise rounded-md px-4 pt-3 pb-4 md:px-5">
              <div className="mb-2 flex min-h-8 flex-wrap items-center justify-between gap-x-4">
                <h2 className="text-title-card text-text">
                  {sdk ? 'Before you run it' : 'What it will do'}
                </h2>
                {showText || (sdk && !other) ? null : (
                  <Button
                    variant="ghost"
                    className="-mr-3"
                    aria-expanded={textShown}
                    aria-controls={textShown ? textId : undefined}
                    onClick={() => setTextOpen((value) => !value)}
                  >
                    {textShown ? 'Hide full text' : 'Show full text'}
                  </Button>
                )}
              </div>
              <PlanList steps={plan} />
              <div className="mt-4 text-body-sm text-text-muted">
                {sdk ? (
                  <div className="flex flex-wrap items-center gap-x-2">
                    <span>A coding agent can do this and add the code.</span>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() =>
                        void copyPrompt(prompt, 'Setup prompt').then((ok) => {
                          if (!ok) setTextOpen(true);
                        })
                      }
                    >
                      {promptCopied ? 'Copied' : 'Copy the prompt for it'}
                    </Button>
                  </div>
                ) : (
                  <p className="max-w-[70ch]">
                    Paste it into {tool}, or into any coding agent on{' '}
                    {other ? 'their' : 'the same'} machine. It reports which
                    files it changed.
                  </p>
                )}
              </div>
            </section>
            {textShown ? (
              <div id={textId}>
                <CodeBlock
                  // A new text starts folded again.
                  key={example?.id ?? textLabel}
                  label={textLabel}
                  code={text}
                  maxLines={showText ? 32 : 24}
                  wrap
                  actions={
                    example && !guide && examples.length > 1 ? (
                      <SegmentedControl
                        ariaLabel="Example language"
                        size="sm"
                        value={example.id}
                        onChange={setExampleId}
                        options={examples.map(({ id, label }) => ({
                          value: id,
                          label,
                        }))}
                      />
                    ) : null
                  }
                />
              </div>
            ) : null}
          </div>
        )}
      </div>
    </div>
  );
}
