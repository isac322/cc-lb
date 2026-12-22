const DOCS = 'https://cc-lb.bhyoo.com/docs/';

export const DOCS_LINKS: readonly { label: string; href: string }[] = [
  { label: 'Documentation', href: DOCS },
  { label: 'Set up cc-lb', href: `${DOCS}getting-started/` },
  { label: 'Run it day to day', href: `${DOCS}operations/` },
];

/** Where the admin token is created and passed to the server. */
export const ADMIN_TOKEN_DOCS = `${DOCS}getting-started/`;

/** The words this console uses, in the order a newcomer meets them. */
export const GLOSSARY: readonly {
  term: string;
  meaning: string;
  href?: string;
}[] = [
  {
    term: 'Upstream',
    meaning:
      'A provider account or API key that cc-lb sends requests through. All your upstreams of one provider form its pool.',
    href: `${DOCS}concepts/upstreams/`,
  },
  {
    term: 'Principal',
    meaning:
      'A person or service that sends requests to cc-lb, with its own keys, allowed models and caps.',
    href: `${DOCS}operations/runtime-management/`,
  },
  {
    term: '5-hour, weekly and monthly limits',
    meaning:
      'Limits the provider puts on a subscription. Each has its own window and starts again when that window resets. A name such as “Weekly limit, Fable only” counts just those models. Limits you set yourself in cc-lb are called caps.',
    href: `${DOCS}concepts/quota-routing/`,
  },
  {
    term: 'Even pace',
    meaning:
      'Where use would be now if it were spread evenly over the window. It is the bright line on every limit. Use beyond the line means the limit may fill before it resets.',
  },
  {
    term: 'Federation',
    meaning:
      'Lets people and workloads sign in through your identity provider, so they need no saved proxy key. Rules decide which principal each sign-in becomes.',
    href: `${DOCS}operations/federation/`,
  },
  {
    term: 'Plugins',
    meaning:
      'Small add-ons that run inside cc-lb. One kind narrows which upstreams a request may use, the other changes the request before it is sent.',
    href: `${DOCS}plugins/`,
  },
  {
    term: 'Keepalive',
    meaning:
      'Small background requests that stop a provider’s prompt cache from expiring between turns, so the next turn can read it at the lower price. They cost a little and do not always pay off.',
    href: `${DOCS}concepts/prompt-cache/`,
  },
];
