import { useState } from 'react';
import { useNumbers } from '../../lib/numbers';
import type { PrincipalDefaultLimit } from '../../lib/queries';
import { ImpactDialog } from '../kit/ImpactDialog';
import { capSentence } from './page/model';

interface Question {
  who: string;
  caps: PrincipalDefaultLimit[];
  answer: (confirmed: boolean) => void;
}

/**
 * Asks before a cap of 0 is saved, because it refuses every request.
 * `confirm` resolves to true at once when no cap is 0.
 */
export function useZeroCapConfirm() {
  const numbers = useNumbers();
  const [question, setQuestion] = useState<Question | null>(null);
  const [open, setOpen] = useState(false);
  const settle = (confirmed: boolean) => {
    setOpen(false);
    question?.answer(confirmed);
  };
  return {
    confirm: (
      who: string,
      caps: readonly PrincipalDefaultLimit[],
    ): Promise<boolean> => {
      const zero = caps.filter((cap) => cap.cap_micros === 0);
      if (zero.length === 0) return Promise.resolve(true);
      const { promise, resolve } = Promise.withResolvers<boolean>();
      setQuestion({ who, caps: zero, answer: resolve });
      setOpen(true);
      return promise;
    },
    // The words stay while the dialog fades out.
    dialog: question ? (
      <ImpactDialog
        open={open}
        title={`Refuse every request from ${question.who}?`}
        stops={question.caps.map(
          (cap) => `${capSentence(cap, numbers)}: every request is refused.`,
        )}
        confirmLabel="Save with a cap of 0"
        onCancel={() => settle(false)}
        onConfirm={() => settle(true)}
      />
    ) : null,
  };
}
