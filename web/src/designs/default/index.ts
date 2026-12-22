import type { Design } from '../types';
import OverviewPage from './OverviewPage';
import { PrincipalsActivity } from './PrincipalsActivity';

const defaultDesign: Design = {
  id: 'default',
  label: 'Current admin',
  OverviewPage,
  PrincipalsActivity,
};
export default defaultDesign;
