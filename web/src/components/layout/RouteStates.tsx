import {
  type ErrorComponentProps,
  Link,
  useRouter,
  useRouterState,
} from '@tanstack/react-router';
import { ChevronRight } from 'lucide-react';
import { createContext, type ReactNode, useContext } from 'react';
import { navItemFor } from '../../designs/registry';
import { DocumentFrame } from '../ui/PageFrame';
import { Button, buttonClassName } from '../ui/primitives';
import { BrandMark } from './BrandMark';

/** Opens search. Null outside the shell, when the shell itself failed. */
export const OpenSearchContext = createContext<(() => void) | null>(null);

function StatePage({
  title,
  message,
  actions,
  children,
}: {
  title: string;
  message: string;
  actions: ReactNode;
  children?: ReactNode;
}) {
  const inShell = useContext(OpenSearchContext) !== null;
  const content = (
    <div className="max-w-[60ch]">
      <p className="text-body text-text-muted">{message}</p>
      <div className="mt-5 flex flex-wrap gap-2">{actions}</div>
      {children}
    </div>
  );
  return inShell ? (
    <DocumentFrame title={title} width="reading">
      {content}
    </DocumentFrame>
  ) : (
    <main className="min-h-dvh bg-bg px-6 py-10 text-text">
      <BrandMark size={32} />
      <h1 className="mb-2 mt-8 text-title-page">{title}</h1>
      {content}
    </main>
  );
}

export function PageNotFound() {
  const openSearch = useContext(OpenSearchContext);
  return (
    <StatePage
      title="Page not found"
      message="This address does not lead to a page in this console. It may be mistyped, or the page may have moved."
      actions={
        <>
          <Link to="/" className={buttonClassName('primary')}>
            Open Overview
          </Link>
          {openSearch ? <Button onClick={openSearch}>Search</Button> : null}
        </>
      }
    />
  );
}

/** One page failed; the navigation around it still works. */
export function PageError({ error, reset }: ErrorComponentProps) {
  const router = useRouter();
  const { pathname, searchStr } = useRouterState({
    select: ({ location }) => location,
    structuralSharing: false,
  });
  const badLink = useRouterState({
    select: ({ matches }) =>
      matches.some(({ searchError }) => searchError != null),
  });
  const page = navItemFor(pathname)?.label ?? 'This page';
  const withoutFilters = (
    <Button
      variant={badLink ? 'primary' : 'secondary'}
      onClick={() =>
        void router.navigate({
          to: pathname,
          search: { range: undefined, provider: undefined },
        })
      }
    >
      Open without filters
    </Button>
  );
  const retry = (
    <Button
      variant={badLink ? 'secondary' : 'primary'}
      onClick={() => {
        reset();
        void router.invalidate();
      }}
    >
      Retry
    </Button>
  );
  return (
    <div role="alert" className="contents">
      <StatePage
        title={`${page} could not open`}
        message={
          badLink
            ? 'The link has a filter or selection that this page cannot read. Open the page without it, or check the link.'
            : 'Something in this page stopped working. Nothing you saved is lost. Try again, or go to another page.'
        }
        actions={
          badLink ? (
            <>
              {withoutFilters}
              {retry}
            </>
          ) : (
            <>
              {retry}
              {searchStr ? withoutFilters : null}
            </>
          )
        }
      >
        <details className="shell-term mt-6">
          <summary className="inline-flex min-h-11 cursor-pointer items-center gap-1.5 rounded-sm pr-2 text-body-sm text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8">
            <ChevronRight
              className="size-3.5 text-text-faint"
              strokeWidth={1.75}
              aria-hidden="true"
            />
            Technical details
          </summary>
          <pre className="mt-1 whitespace-pre-wrap wrap-anywhere rounded-md bg-raise p-3 font-mono text-data text-text-muted">
            {error instanceof Error ? error.message : String(error)}
          </pre>
        </details>
      </StatePage>
    </div>
  );
}
