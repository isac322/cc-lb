import { useDesign } from '../../../designs/registry';

export function UsageTab({
  principalId,
  rangeControl,
}: {
  principalId: string;
  /** False where the page already shows the range. */
  rangeControl: boolean;
}) {
  const { PrincipalsActivity } = useDesign();
  return PrincipalsActivity ? (
    <PrincipalsActivity principalId={principalId} rangeControl={rangeControl} />
  ) : null;
}
