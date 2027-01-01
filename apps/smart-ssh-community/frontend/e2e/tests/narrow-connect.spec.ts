// Issue #582, Spec 0113 §5a: the Connect area (server tree, session picker,
// first-run notice) at phone width. Tagged `@phone`: runs in the phone projects only.
import { expect, test } from "../support/app";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { aiProvider, ACKNOWLEDGED, group, populated, server } from "../support/data";
import { expectFullyInViewport, expectNoHorizontalPageScroll, expectUsable } from "../support/layout";
import { captureScreen } from "../support/screenshots";

test.describe("narrow Connect area @phone", () => {
  test("nested server tree has no horizontal scroll; no row actions, rows are at least 52 px high", async ({ app }) => {
    await app.launch({
      ...populated(),
      groups: [
        ...populated().groups!,
        group({ id: "g-deep", name: "A very long folder name that keeps going and going", parentId: "g-web" }),
      ],
      servers: [
        ...populated().servers!,
        server({ id: "s-long", name: "an-extremely-long-server-name-for-the-phone-layout", host: "a-very-long-hostname.internal.example.test", groupId: "g-deep", tags: ["one", "two", "three"] }),
      ],
    });
    const page = app.page;
    await expectNoHorizontalPageScroll(page);
    await expect(page.getByRole("button", { name: /^Move “.*” to…$/ })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^New server in/ })).toHaveCount(0);
    for (const row of await page.getByRole("button", { name: /^(db-primary|web-1|lab-box|standalone|an-extremely)/ }).all()) {
      expect((await row.boundingBox())!.height).toBeGreaterThanOrEqual(52);
    }
    await expectNoSeriousA11yViolations(page, "narrow server tree");
    await captureScreen(page, "connect-narrow-tree");
  });

  test("the connector rule runs under the folder chevron at three levels", async ({ app }) => {
    await app.launch(populated());
    const page = app.page;
    const prod = page.getByRole("button", { name: /^Production/ });
    const web = page.getByRole("button", { name: /^Web/ });
    const web1 = page.getByRole("button", { name: /^web-1\b/ });
    await expect(web1).toBeVisible();
    expect((await prod.locator("svg").first().boundingBox())!.width).toBe(20);
    // A group's children container has a 1 px left rule at the parent's chevron centre.
    for (const group of [prod, web]) {
      const chevron = (await group.locator("svg").first().boundingBox())!;
      const box = (await group.locator("xpath=ancestor::li[1]/ul").boundingBox())!;
      expect(Math.abs(box.x - (chevron.x + chevron.width / 2))).toBeLessThanOrEqual(1.5);
    }
    // Each level sits to the right of its parent.
    const x = async (l: import("@playwright/test").Locator) => (await l.boundingBox())!.x;
    expect(await x(web)).toBeGreaterThan(await x(prod));
    expect(await x(web1)).toBeGreaterThan(await x(web));
    await expectNoHorizontalPageScroll(page);
  });

  test("session picker: New conversation and the list are usable; selecting resumes", async ({ app }) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      // Saved chats are offered only with an active AI provider (#2238).
      aiProviders: [aiProvider()],
      chatSessions: {
        "s-1": Array.from({ length: 12 }, (_, i) => ({
          sessionId: `c-${i}`,
          title: i === 0 ? "Check disk usage on the volume holding the database backups" : `Session ${i}`,
          startedAt: "2026-05-01T10:00:00Z",
          endedAt: null,
          messageCount: 3,
        })),
      },
      commands: { resume_chat_session: { hold: true } },
    });
    const page = app.page;
    await page.getByRole("button", { name: /^alpha\b/ }).click();
    const dialog = page.getByRole("dialog");
    await expectFullyInViewport(dialog);
    await expectUsable(dialog.getByRole("button", { name: "New conversation", exact: true }));
    await expectUsable(dialog.getByRole("button", { name: "Cancel", exact: true }));
    await expectUsable(dialog.getByRole("button", { name: "Rename", exact: true }).first());
    await expectNoHorizontalPageScroll(page);
    await expectNoSeriousA11yViolations(page, "narrow session picker");
    await captureScreen(page, "connect-narrow-session-picker");
    await dialog.getByRole("button", { name: /Session 1\b/ }).click();
    await expect(page.getByRole("heading", { name: "Connecting to alpha …" })).toBeVisible();
  });

  test("first-run notice fits the width and Continue is usable", async ({ app }) => {
    await app.launch({ servers: [server({ id: "s-1", name: "alpha" })] });
    const page = app.page;
    await page.getByRole("button", { name: /^alpha\b/ }).click();
    const dialog = page.getByRole("dialog");
    await expectFullyInViewport(dialog);
    await expectUsable(dialog.getByRole("checkbox"));
    await expectUsable(dialog.getByRole("button", { name: "Continue", exact: true }));
    await expectNoHorizontalPageScroll(page);
    await captureScreen(page, "connect-narrow-first-run");
  });
});
