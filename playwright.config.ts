import { defineConfig } from '@playwright/test';

// Override when several checkouts run their suites at the same time.
const port = Number(process.env.PRISM_PW_PORT) || 5178;
const origin = `http://127.0.0.1:${port}`;

export default defineConfig({
  testDir: './tests',
  globalSetup: './tests/global-setup.ts',
  timeout: 30000,
  use: { baseURL: origin, viewport: { width: 1440, height: 960 } },
  webServer: { command: `npm run web -- --host 127.0.0.1 --port ${port} --strictPort`, url: `${origin}/tests/notebook/study-harness.html`, reuseExistingServer: false },
});
