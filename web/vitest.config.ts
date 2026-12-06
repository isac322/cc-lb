import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  test: {
    projects: [
      {
        test: {
          name: 'lib',
          environment: 'node',
          include: [
            'src/lib/**/*.test.ts',
            'src/components/ui/latency/**/*.test.ts',
            'src/routes/**/*.test.ts',
            'src/components/upstreams/**/*.test.ts',
            'src/components/connect/**/*.test.ts',
            'src/components/federation/**/*.test.ts',
            'src/overview/**/*.test.ts',
            'src/components/principals/cache-keepalive/__tests__/liveMergeSessions.test.ts',
          ],
          exclude: ['src/lib/hooks/__tests__/**'],
        },
      },
      {
        test: {
          name: 'components',
          environment: 'jsdom',
          setupFiles: ['./vitest.setup.ts'],
          include: [
            'src/lib/hooks/__tests__/**/*.test.ts',
            'src/lib/**/*.test.tsx',
            'src/components/__tests__/**/*.test.tsx',
            'src/components/**/*.test.tsx',
            'src/overview/**/*.test.tsx',
            'src/designs/**/*.test.tsx',
            // Route-adjacent tests use the TanStack `-` prefix (e.g. `-plugins.test.tsx`).
            'src/routes/**/-*.test.tsx',
          ],
        },
      },
    ],
  },
});
