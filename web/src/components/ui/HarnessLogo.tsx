import aside from '../../assets/harness/aside.svg';
import claudeCode from '../../assets/harness/claude_code.png';
import codex from '../../assets/harness/codex.png';
import hermes from '../../assets/harness/hermes.png';
import museCode from '../../assets/harness/muse_code.svg';
import omp from '../../assets/harness/omp.png';
import opencode from '../../assets/harness/opencode.png';
import senpi from '../../assets/harness/senpi.svg';
import type { HARNESS_LABELS } from '../../lib/harnessIdentity';

const marks: Record<keyof typeof HARNESS_LABELS, string> = {
  claude_code: claudeCode,
  codex,
  omp,
  opencode,
  hermes,
  aside,
  senpi,
  muse_code: museCode,
};

export function HarnessLogo({ harness }: { harness: string }) {
  if (!Object.hasOwn(marks, harness)) return null;
  return (
    <img
      src={marks[harness as keyof typeof marks]}
      alt=""
      width={16}
      height={16}
      className="size-4 shrink-0 object-contain"
    />
  );
}
