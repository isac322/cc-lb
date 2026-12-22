import { Button as SdkButton } from '@ui-sdk/react/button';
import { CircleAlert, TriangleAlert } from 'lucide-react';
import { configSettingName } from '../../lib/configEditorModel';

export interface ListedIssue {
  path: string;
  message: string;
  severity: 'error' | 'warning';
  code?: string;
}

/** Problems of the draft; each one leads to its setting. */
export function IssueList({
  issues,
  onOpen,
}: {
  issues: readonly ListedIssue[];
  onOpen: (path: string) => void;
}) {
  return (
    <ul className="flex flex-col gap-2">
      {issues.map((issue) => {
        const error = issue.severity === 'error';
        const Icon = error ? CircleAlert : TriangleAlert;
        return (
          <li
            key={`${issue.path}\u0000${issue.code}\u0000${issue.message}`}
            className="flex items-start gap-2.5 text-body"
          >
            <Icon
              aria-hidden="true"
              strokeWidth={1.75}
              className={`mt-0.5 size-4 shrink-0 ${error ? 'text-danger-text' : 'text-warn-text'}`}
            />
            <span className="min-w-0 [overflow-wrap:anywhere]">
              <span className="sr-only">{error ? 'Error: ' : 'Warning: '}</span>
              {issue.path ? (
                <>
                  <SdkButton
                    type="button"
                    className="rounded-xs text-left font-medium text-accent-text underline underline-offset-2 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                    onClick={() => onOpen(issue.path)}
                  >
                    {configSettingName(issue.path)}
                  </SdkButton>
                  <span className="text-text-faint">{': '}</span>
                </>
              ) : null}
              <span className="text-text">{issue.message}</span>
              {issue.code ? (
                <span className="ml-2 font-mono text-[0.75rem] text-text-faint">
                  {issue.code}
                </span>
              ) : null}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
