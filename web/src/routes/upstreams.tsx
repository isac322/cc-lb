import { createFileRoute, stripSearchParams } from '@tanstack/react-router';
import {
  UPSTREAM_SEARCH_DEFAULTS,
  upstreamSearchSchema,
} from '../components/upstreams/page/search';
import { UpstreamsPage } from '../components/upstreams/page/UpstreamsPage';

export { DetailView } from '../components/upstreams/page/DetailView';

export const Route = createFileRoute('/upstreams')({
  validateSearch: upstreamSearchSchema,
  // Defaults stay out of the address bar.
  search: { middlewares: [stripSearchParams(UPSTREAM_SEARCH_DEFAULTS)] },
  component: UpstreamsPage,
});
