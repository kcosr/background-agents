import { expect, test, type Page } from "@playwright/test";

async function signInLocalUser(
  page: Page,
  user: { username: string; name: string; email: string }
) {
  await page.goto("/");
  await page.getByLabel("Username").fill(user.username);
  await page.getByLabel("Display name").fill(user.name);
  await page.getByLabel("Email").fill(user.email);
  await page.getByRole("button", { name: "Continue locally" }).click();
}

test("local users can share a self-hosted session", async ({ browser, page }) => {
  await signInLocalUser(page, {
    username: "alice",
    name: "Alice",
    email: "alice@local.open-inspect.test",
  });
  await expect(page.getByRole("heading", { name: /Welcome to/i })).toBeVisible();
  await expect(page.getByText("workspace")).toBeVisible();

  const prompt = "Playwright self-hosted local multi-user smoke";
  await page.getByPlaceholder("What do you want to build?").fill(prompt);
  await page.getByRole("button", { name: /Send/i }).click();

  await expect(page).toHaveURL(/\/session\/[0-9a-f-]+/);
  const sessionUrl = page.url();
  await expect(page.getByText(prompt)).toBeVisible();
  await expect(page.getByText("Session access")).toBeVisible();

  await page.getByPlaceholder("Username").fill("bob");
  await page.getByPlaceholder("Display name").fill("Bob");
  await page.getByPlaceholder("Email").fill("bob@local.open-inspect.test");
  await page.getByRole("button", { name: "Add" }).click();
  await expect(page.getByText("local:bob")).toBeVisible();

  const bobContext = await browser.newContext();
  const bobPage = await bobContext.newPage();
  try {
    await bobPage.goto(sessionUrl);
    await bobPage.getByLabel("Username").fill("bob");
    await bobPage.getByLabel("Display name").fill("Bob");
    await bobPage.getByLabel("Email").fill("bob@local.open-inspect.test");
    await bobPage.getByRole("button", { name: "Continue locally" }).click();
    await expect(bobPage).toHaveURL(/\/session\/[0-9a-f-]+/);
    await expect(bobPage.getByText(prompt)).toBeVisible();
    await expect(bobPage.getByText("Alice", { exact: true }).first()).toBeVisible();
    await expect(bobPage.getByText("2 prompt engineers")).toBeVisible();
  } finally {
    await bobContext.close();
  }

  const sessionsResponse = await page.request.get("/api/sessions");
  expect(sessionsResponse.ok()).toBe(true);
  const sessionsBody = await sessionsResponse.json();
  expect(sessionsBody.sessions).toEqual(
    expect.arrayContaining([
      expect.objectContaining({
        repoProvider: "github",
        repoOwner: "local",
        repoName: "workspace",
      }),
    ])
  );
});
