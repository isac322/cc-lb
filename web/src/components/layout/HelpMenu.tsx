import {
  Popover,
  PopoverContent,
  PopoverTitle,
  PopoverTrigger,
} from '@ui-sdk/react/popover';
import { ArrowUpRight, ChevronRight, HelpCircle } from 'lucide-react';
import { cx, Hint } from '../ui/primitives';
import { DOCS_LINKS, GLOSSARY } from './glossary';
import { SHORTCUTS } from './shortcuts';
import { usePageMenu } from './usePageMenu';

const ROW =
  'press flex min-h-11 w-full items-center gap-2 rounded-sm px-2.5 text-body text-text transition-colors hover:bg-overlay-5 lg:min-h-8 ' +
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2';

function Heading({ children }: { children: string }) {
  return (
    <h3 className="px-2.5 pb-1 pt-4 text-caption font-medium text-text-faint">
      {children}
    </h3>
  );
}

/** Docs, the console's vocabulary and its keys: shared by the menu and More. */
export function HelpContent({ shortcuts }: { shortcuts: boolean }) {
  return (
    <>
      <ul>
        {DOCS_LINKS.map(({ label, href }) => (
          <li key={href}>
            <a
              href={href}
              target="_blank"
              rel="noopener noreferrer"
              className={ROW}
            >
              {label}
              <span className="sr-only">(opens in a new tab)</span>
              <ArrowUpRight
                className="ml-auto size-3.5 shrink-0 text-text-faint"
                strokeWidth={1.75}
                aria-hidden="true"
              />
            </a>
          </li>
        ))}
      </ul>
      <Heading>What the words mean</Heading>
      {GLOSSARY.map(({ term, meaning, href }) => (
        <details key={term} name="shell-glossary" className="shell-term">
          <summary className={cx(ROW, 'cursor-pointer')}>
            <ChevronRight
              className="size-3.5 shrink-0 text-text-faint"
              strokeWidth={1.75}
              aria-hidden="true"
            />
            {term}
          </summary>
          <p className="pb-2.5 pl-8 pr-2.5 pt-0.5 text-body-sm text-text-muted">
            {meaning}
            {href ? (
              <>
                {' '}
                <a
                  href={href}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="touch-target whitespace-nowrap rounded-xs text-accent-text underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                >
                  Read more
                  <span className="sr-only">
                    {' '}
                    about {term} (opens in a new tab)
                  </span>
                </a>
              </>
            ) : null}
          </p>
        </details>
      ))}
      {shortcuts ? (
        <>
          <Heading>Keyboard</Heading>
          <dl className="px-2.5 pb-1.5">
            {SHORTCUTS.map(({ keys, does }) => (
              <div
                key={keys}
                className="flex items-baseline gap-3 py-1 text-body-sm"
              >
                <dt className="w-14 shrink-0 whitespace-nowrap text-text">
                  <kbd className="font-sans font-medium">{keys}</kbd>
                </dt>
                <dd className="text-text-muted">{does}</dd>
              </div>
            ))}
          </dl>
        </>
      ) : null}
    </>
  );
}

export function HelpMenu() {
  const { menu, finalFocus } = usePageMenu();
  return (
    <Popover {...menu}>
      <Hint label="Help" side="bottom" showsName>
        <PopoverTrigger
          aria-label="Help"
          className="inline-flex size-8 shrink-0 items-center justify-center rounded-md press text-text-muted transition-colors hover:bg-raise hover:text-text data-[open]:bg-raise-2 data-[open]:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          <HelpCircle
            className="size-4"
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </PopoverTrigger>
      </Hint>
      <PopoverContent
        side="bottom"
        align="end"
        sideOffset={6}
        collisionPadding={8}
        finalFocus={finalFocus}
        className="surface-overlay z-50 max-h-[var(--available-height)] w-88 max-w-[calc(100vw-1rem)] overflow-y-auto overscroll-contain rounded-[10px] p-1.5 outline-none"
      >
        <PopoverTitle className="sr-only">Help</PopoverTitle>
        <HelpContent shortcuts />
      </PopoverContent>
    </Popover>
  );
}
