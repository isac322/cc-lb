import type { PluginEntry } from '../../lib/queries';
import { Section } from '../ui/primitives';

/**
 * Same look as a `secondary` md `Button`, for real navigation anchors. Phones
 * stack them full width at a 40px touch height.
 */
const SECONDARY_LINK_CLASS =
  'inline-flex min-h-8 items-center justify-center rounded-sm border border-subtle-strong px-3 py-1.5 text-label font-medium text-center text-text transition-colors hover:bg-panel-strong focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-sm:min-h-10 max-sm:w-full';

export function PluginDetailApply({ plugin }: { plugin: PluginEntry }) {
  const hasRouter = plugin.supported_slots?.includes('router');
  const hasShape = plugin.supported_slots?.includes('shape');

  if (!hasRouter && !hasShape) {
    return null;
  }

  return (
    <Section title="Use this plugin">
      <div className="flex flex-col gap-2 sm:flex-row sm:flex-wrap">
        <a href="/principals" className={SECONDARY_LINK_CLASS}>
          Configure on Principals
        </a>
        <a href="/plugins?tab=defaults" className={SECONDARY_LINK_CLASS}>
          Configure new principal defaults
        </a>
        {hasShape && (
          <a href="/upstreams" className={SECONDARY_LINK_CLASS}>
            Apply to warmup dialect
          </a>
        )}
      </div>
    </Section>
  );
}
