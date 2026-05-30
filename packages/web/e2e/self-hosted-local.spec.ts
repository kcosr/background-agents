import { expect, test } from "@playwright/test";

test("local auth user can create a self-hosted session", async ({ page }) => {
  await page.goto("/");

  await page.getByRole("button", { name: "Continue locally" }).click();
  await expect(page.getByRole("heading", { name: /Welcome to/i })).toBeVisible();
  await expect(page.getByText("workspace")).toBeVisible();

  const prompt = "Playwright self-hosted local smoke";
  await page.getByPlaceholder("What do you want to build?").fill(prompt);
  await page.getByRole("button", { name: /Send/i }).click();

  await expect(page).toHaveURL(/\/session\/[0-9a-f-]+/);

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
