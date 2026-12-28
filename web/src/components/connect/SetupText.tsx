import { Check, Copy } from 'lucide-react';
import { useId, useMemo, useRef } from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { CopyLabel } from '../ui/CopyLabel';
import { Button } from '../ui/primitives';
import { connectClient } from './clients';
import {
  buildConnectAgentPrompt,
  buildConnectManualSnippets,
  type ConnectGeneratorInput,
} from './connectGenerators';
import { fieldErrorId } from './SignInFields';
import type { ConnectField } from './useConnectSetup';

export type SetupFormat = 'prompt' | 'manual';

function TextPanel({
  title,
  subtitle,
  text,
  noun,
  primary = false,
  invalidField,
  onInvalid,
}: {
  title: string;
  subtitle?: string;
  text: string;
  /** Names the text in the toast: "Setup prompt copied". */
  noun: string;
  primary?: boolean;
  invalidField: ConnectField | null;
  onInvalid: () => void;
}) {
  const { copied, copy } = useCopyButton();
  const titleId = useId();
  const textRef = useRef<HTMLPreElement>(null);
  const blocked = invalidField !== null;
  const copyText = async () => {
    if (blocked) {
      onInvalid();
      return;
    }
    // The browser refused every way to copy: leave the text selected instead.
    if (!(await copy(text, noun)) && textRef.current) {
      textRef.current.parentElement?.focus();
      window.getSelection()?.selectAllChildren(textRef.current);
    }
  };
  return (
    <section
      aria-labelledby={titleId}
      className="min-w-0 rounded-md surface-raise"
    >
      <div className="flex items-start justify-between gap-3 py-2.5 pr-2.5 pl-4">
        <div className="min-w-0 self-center">
          <h2
            id={titleId}
            className="text-title-card text-text [overflow-wrap:anywhere]"
          >
            {title}
          </h2>
          {subtitle ? (
            <p className="mt-0.5 text-body-sm text-text-muted [overflow-wrap:anywhere]">
              {subtitle}
            </p>
          ) : null}
        </div>
        <Button
          variant={primary && !blocked ? 'primary' : 'secondary'}
          className={blocked ? 'control-disabled' : undefined}
          aria-label={primary ? undefined : `Copy ${title}`}
          aria-disabled={blocked || undefined}
          aria-describedby={blocked ? fieldErrorId(invalidField) : undefined}
          iconLeft={
            copied ? (
              <Check aria-hidden="true" strokeWidth={1.75} />
            ) : (
              <Copy aria-hidden="true" strokeWidth={1.75} />
            )
          }
          onClick={() => void copyText()}
        >
          <CopyLabel copied={copied} label={primary ? 'Copy prompt' : 'Copy'} />
        </Button>
      </div>
      <section
        aria-label={`${title} text`}
        tabIndex={0}
        className="max-h-[30rem] overflow-auto rounded-b-md border-t border-subtle px-4 py-3 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
      >
        <pre
          ref={textRef}
          className="m-0 font-mono text-[0.78125rem] leading-5 whitespace-pre-wrap text-text [overflow-wrap:anywhere]"
        >
          {text}
        </pre>
      </section>
    </section>
  );
}

/** The generated setup: one prompt for a coding agent, or the steps by hand. */
export function SetupText({
  input,
  format,
  invalidField,
  onInvalid,
}: {
  input: ConnectGeneratorInput;
  format: SetupFormat;
  invalidField: ConnectField | null;
  onInvalid: () => void;
}) {
  const panels = useMemo(
    () =>
      format === 'prompt'
        ? [
            {
              // A new text starts at its top, not where the last one was left.
              id: `prompt-${input.client}`,
              title: `${connectClient(input.client).label} prompt`,
              subtitle: undefined,
              text: buildConnectAgentPrompt(input),
              noun: 'Setup prompt',
            },
          ]
        : buildConnectManualSnippets(input).map((snippet) => ({
            id: snippet.id,
            title: snippet.title,
            subtitle: snippet.subtitle,
            text: snippet.code,
            noun: snippet.title,
          })),
    [format, input],
  );
  return (
    <div className="flex min-w-0 flex-col gap-4">
      {panels.map(({ id, ...panel }) => (
        <TextPanel
          key={id}
          {...panel}
          primary={format === 'prompt'}
          invalidField={invalidField}
          onInvalid={onInvalid}
        />
      ))}
    </div>
  );
}
