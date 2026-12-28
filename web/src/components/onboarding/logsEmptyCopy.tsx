import { OnboardingLink } from './OnboardingLink';

/**
 * Copy for Logs before any request was recorded: it names the next step. The
 * action is a module-level element so the memoized table keeps a stable prop.
 */
export const LOGS_EMPTY_COPY = {
  unfiltered: {
    title: 'No requests yet',
    action: <OnboardingLink target="principals">Issue a key</OnboardingLink>,
  },
} as const;
