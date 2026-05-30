import { defineConfig, devices } from "@playwright/test";

const controlPort = process.env.OI_PLAYWRIGHT_CONTROL_PORT ?? "18789";
const webPort = process.env.OI_PLAYWRIGHT_WEB_PORT ?? "13000";
const controlUrl = `http://127.0.0.1:${controlPort}`;
const webUrl = `http://127.0.0.1:${webPort}`;
const cacheRoot = "../../.cache/open-inspect-playwright";

export default defineConfig({
  testDir: "./e2e",
  timeout: 60_000,
  expect: {
    timeout: 15_000,
  },
  fullyParallel: false,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: webUrl,
    trace: "on-first-retry",
    screenshot: "only-on-failure",
  },
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"] },
    },
  ],
  webServer: [
    {
      command: [
        `rm -rf ${cacheRoot}`,
        `mkdir -p ${cacheRoot}`,
        [
          "env",
          `OI_SELF_HOSTED_ADDR=127.0.0.1:${controlPort}`,
          `OI_SELF_HOSTED_DB=${cacheRoot}/control.sqlite3`,
          `OI_SELF_HOSTED_MEDIA_ROOT=${cacheRoot}/media`,
          `OI_SELF_HOSTED_CONTROL_URL=${controlUrl}`,
          "OI_SELF_HOSTED_SECRET_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
          "OI_SELF_HOSTED_SANDBOX_PROVIDER=mock",
          "OI_LOCAL_REPOS=github:local/workspace:main,gitlab:platform/service:trunk",
          "cargo run --manifest-path ../self-hosted-control/Cargo.toml",
        ].join(" "),
      ].join(" && "),
      url: `${controlUrl}/health`,
      timeout: 240_000,
      reuseExistingServer: false,
    },
    {
      command: `npm run dev -- --hostname 127.0.0.1 --port ${webPort}`,
      url: webUrl,
      timeout: 240_000,
      reuseExistingServer: !process.env.CI,
      env: {
        OI_WEB_AUTH_MODE: "local",
        NEXT_PUBLIC_OI_WEB_AUTH_MODE: "local",
        OI_LOCAL_USER_ID: "playwright-user",
        OI_LOCAL_USER_NAME: "Playwright User",
        OI_LOCAL_USER_EMAIL: "playwright@example.test",
        NEXTAUTH_URL: webUrl,
        NEXTAUTH_SECRET: "playwright-local-secret",
        INTERNAL_CALLBACK_SECRET: "playwright-internal-secret",
        CONTROL_PLANE_URL: controlUrl,
        NEXT_PUBLIC_WS_URL: controlUrl.replace("http://", "ws://"),
      },
    },
  ],
});
