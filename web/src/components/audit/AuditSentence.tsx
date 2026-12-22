import type { SentencePart } from './auditSentence';

/** An audit sentence: names stand out, the words between them stay quiet. */
export function AuditSentence({ parts }: { parts: readonly SentencePart[] }) {
  return parts.map((part, index) =>
    typeof part === 'string' ? (
      part
    ) : part.mono ? (
      <span key={index} className="font-mono text-data text-text wrap-anywhere">
        {part.name}
      </span>
    ) : (
      // An inline block moves to the next line whole instead of breaking at a
      // hyphen; it wraps inside only when it is wider than the line.
      <span
        key={index}
        className="inline-block max-w-full font-medium text-text wrap-anywhere"
      >
        {part.name}
      </span>
    ),
  );
}
