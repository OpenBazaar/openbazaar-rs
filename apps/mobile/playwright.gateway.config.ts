import { defineConfig } from '@playwright/test'

// Gateway browser tests. Each test starts ob-gateway with a mocked local node.
// Build first: cargo build -p ob-gateway --locked
export default defineConfig({
  testDir: './e2e/gateway',
  fullyParallel: false,
  workers: 1,
  timeout: 45000,
  expect: { timeout: 10000 },
  projects: [{ name: 'gateway' }],
  use: {
    viewport: { width: 1366, height: 900 },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure'
  }
})
