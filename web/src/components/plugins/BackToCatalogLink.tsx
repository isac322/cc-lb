import { Button as SdkButton } from '@ui-sdk/react/button';
import { ArrowLeft } from 'lucide-react';

/** A quiet 12px "Plugins" link that sits above the plugin name h1. */
export function BackToCatalogLink({ onBack }: { onBack: () => void }) {
  return (
    <SdkButton
      type="button"
      onClick={onBack}
      aria-label="Back to plugins"
      className="-ml-1 inline-flex h-11 md:h-6 items-center gap-1 rounded-sm px-1 text-caption text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
    >
      <ArrowLeft className="size-3.5" strokeWidth={1.75} aria-hidden="true" />
      Plugins
    </SdkButton>
  );
}
