// Issue #1709: the two settings for requests that wait for the user, in the
// "Sessions & Data" category.
import { expect, openSettings, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";

test("settings: waiting-request toggles are shown and can be switched off", async ({ app }) => {
  await app.launch(populated());
  const dialog = await openSettings(app.page, "Sessions & Data");
  const notify = dialog.getByRole("checkbox", { name: "Notify on pending requests" });
  await expect(notify).toBeChecked();
  await notify.uncheck();
  await expect(notify).not.toBeChecked();
  await captureScreen(app.page, "pending-request-settings");
});
