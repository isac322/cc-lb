import { createFileRoute, stripSearchParams } from '@tanstack/react-router';
import {
  PRINCIPAL_SEARCH_DEFAULTS,
  principalSearchSchema,
} from '../components/principals/page/model';
import { PrincipalsPage } from '../components/principals/page/PrincipalsPage';

export const Route = createFileRoute('/principals')({
  validateSearch: principalSearchSchema,
  // Defaults stay out of the address bar.
  search: { middlewares: [stripSearchParams(PRINCIPAL_SEARCH_DEFAULTS)] },
  component: PrincipalsPage,
});
