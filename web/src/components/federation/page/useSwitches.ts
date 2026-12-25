import { useRef } from 'react';
import type { FederationIssuer, FederationRule } from '../../../lib/api';
import { reportFailure } from '../../../lib/errors';
import {
  useUpdateFederationIssuer,
  useUpdateFederationRule,
} from '../../../lib/queries';
import { undoToast } from '../../kit/undoToast';
import type { FederationData } from './useFederationData';

type Update = (request: {
  id: string;
  revision: number;
  body: { enabled: boolean };
}) => Promise<{ revision: number }>;

/** Turns providers and rules on and off, with Undo. */
export function useSwitches(data: FederationData) {
  const updateIssuer = useUpdateFederationIssuer();
  const updateRule = useUpdateFederationRule();
  // The pending state arrives a render late; a double click is faster.
  const running = useRef(new Set<string>());

  const change = async (
    update: Update,
    { id, name, revision }: { id: string; name: string; revision: number },
    enabled: boolean,
  ) => {
    const saved = await update({ id, revision, body: { enabled } });
    undoToast({
      key: `federation:${id}:enabled`,
      message: `${name} is ${enabled ? 'on' : 'off'}`,
      onUndo: () => {
        update({
          id,
          revision: saved.revision,
          body: { enabled: !enabled },
        }).catch((cause: unknown) =>
          reportFailure(
            `${name} was not turned ${enabled ? 'off' : 'on'} again`,
            cause,
          ),
        );
      },
    });
  };
  const switchIssuer = (issuer: FederationIssuer, enabled: boolean) =>
    change(updateIssuer.mutateAsync, issuer, enabled);
  const switchRule = (rule: FederationRule, enabled: boolean) =>
    change(updateRule.mutateAsync, rule, enabled);

  /** Nothing stops when something is turned on, so it needs no question. */
  const turnOn = async (
    record: { id: string; name: string },
    run: () => Promise<void>,
  ) => {
    if (running.current.has(record.id)) return;
    running.current.add(record.id);
    try {
      await run();
    } catch (cause) {
      reportFailure(`${record.name} was not turned on`, cause);
      void data.refetch();
    } finally {
      running.current.delete(record.id);
    }
  };
  return {
    switchIssuer,
    switchRule,
    turnOnIssuer: (issuer: FederationIssuer) =>
      turnOn(issuer, () => switchIssuer(issuer, true)),
    turnOnRule: (rule: FederationRule) =>
      turnOn(rule, () => switchRule(rule, true)),
  };
}
