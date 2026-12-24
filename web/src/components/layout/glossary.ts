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
    meaning: 'A provider account or API key that requests go through.',
    href: `${DOCS}concepts/upstreams/`,
  },
  {
    term: 'Principal',
    meaning: 'A person or service that sends requests.',
    href: `${DOCS}operations/runtime-management/`,
  },
  {
    term: '5-hour, weekly and monthly limits',
    meaning: 'Limits a provider sets. The ones you set are called caps.',
    href: `${DOCS}concepts/quota-routing/`,
  },
  {
    term: 'Even pace',
    meaning: 'Where use would be if spread evenly over the window.',
  },
  {
    term: 'Federation',
    meaning: 'Sign-in through your identity provider instead of a proxy key.',
    href: `${DOCS}operations/federation/`,
  },
  {
    term: 'Plugins',
    meaning: 'Add-ons that choose upstreams or change requests.',
    href: `${DOCS}plugins/`,
  },
  {
    term: 'Keepalive',
    meaning: 'Small requests that keep a prompt cache alive between turns.',
    href: `${DOCS}concepts/prompt-cache/`,
  },
];
