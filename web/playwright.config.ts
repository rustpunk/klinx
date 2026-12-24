import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "tests",
  fullyParallel: true,
  workers: 4,
  timeout: 15_000,
  use: {
    // Use an installed browser instead of the one Playwright would download.
    launchOptions: { executablePath: process.env.KLINX_CHROMIUM },
    colorScheme: "light",
    viewport: { width: 1440, height: 900 },
  },
});
