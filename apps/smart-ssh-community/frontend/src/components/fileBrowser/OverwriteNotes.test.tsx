// Issue #2275: what the overwrite confirmations say about links and about
// files that are written in place.
import { render, screen, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";

import type { ConfirmedOverwriteDto } from "../../api/types";
import { testI18n } from "../../testI18n";
import { EditUploadDialog } from "./EditUploadDialog";
import { FolderConfirmDialog } from "./FolderConfirmDialog";
import { FolderSummaryDialog } from "./FolderSummaryDialog";
import { UploadConflictDialog } from "./UploadConflictDialog";

// The target holds a zero-width space, which is shown as its escape.
const linked: ConfirmedOverwriteDto = { linkTarget: "/srv/real\u200b.bin", inPlace: true };
const shownTarget = "/srv/real\\u200b.bin";
const plain: ConfirmedOverwriteDto = { linkTarget: null, inPlace: false };

const linkText = () => testI18n.t("fileBrowser.overwriteLink");
const inPlaceText = () => testI18n.t("fileBrowser.overwriteInPlace");
const severalText = () => testI18n.t("fileBrowser.folderUpload.inPlaceNotice");

function wrap(ui: ReactNode) {
  return render(<I18nextProvider i18n={testI18n}>{ui}</I18nextProvider>);
}

const dialogs: [string, (overwrite: ConfirmedOverwriteDto) => ReactNode][] = [
  [
    "upload conflict",
    (overwrite) => (
      <UploadConflictDialog
        conflict={{
          localPath: "/tmp/a.bin",
          remotePath: "/srv/a.bin",
          localPreview: { text: null, size: 1 },
          remoteText: null,
          remoteReadFailure: null,
          remoteSize: 1,
          overwrite,
        }}
        elevated={false}
        elevatedUser={null}
        onCancel={vi.fn()}
        onConfirm={vi.fn()}
      />
    ),
  ],
  [
    "edit upload",
    (overwrite) => (
      <EditUploadDialog
        offer={{
          localText: null,
          localSize: 1,
          remoteText: null,
          remoteReadFailure: null,
          remoteChangedSinceDownload: false,
          overwrite,
        }}
        remotePath="/srv/a\u200b.bin"
        uploadAs={null}
        sessionElevatedUser={null}
        onCancel={vi.fn()}
        onConfirm={vi.fn()}
      />
    ),
  ],
];

describe.each(dialogs)("%s dialog", (_name, dialog) => {
  it("names the link target and the in-place write", () => {
    wrap(dialog(linked));
    const shown = screen.getByRole("dialog");
    expect(within(shown).getByText(linkText())).toBeInTheDocument();
    expect(within(shown).getByText(shownTarget)).toBeInTheDocument();
    expect(within(shown).getByText(inPlaceText())).toBeInTheDocument();
  });

  it("says neither for a plain file that is replaced as a whole", () => {
    wrap(dialog(plain));
    const shown = screen.getByRole("dialog");
    expect(within(shown).queryByText(linkText())).not.toBeInTheDocument();
    expect(within(shown).queryByText(inPlaceText())).not.toBeInTheDocument();
  });
});

it("the edit upload dialog names the path it uploads to", () => {
  wrap(dialogs[1][1](plain));
  expect(within(screen.getByRole("dialog")).getByText("/srv/a\\u200b.bin")).toBeInTheDocument();
});

describe("folder upload confirmation", () => {
  const folder = (overwrites: (ConfirmedOverwriteDto & { path: string })[]) => (
    <FolderConfirmDialog
      folderConfirm={{
        localPath: "/home/me/site",
        remoteDir: "/srv",
        preview: { folderName: "site", fileCount: 3, folderCount: 1, overwrites, skipped: [] },
      }}
      onCancel={vi.fn()}
      onConfirm={vi.fn()}
    />
  );

  it("marks each file with its link target and its in-place write", () => {
    wrap(
      folder([
        { path: "/srv/site/link", linkTarget: linked.linkTarget, inPlace: false },
        { path: "/srv/site/locked", linkTarget: null, inPlace: true },
        { path: "/srv/site/pl\u200bain", ...plain },
      ]),
    );
    const [link, locked, other] = within(screen.getByRole("dialog")).getAllByRole("listitem");
    const entry = testI18n.t("fileBrowser.folderUpload.inPlaceEntry");
    expect(within(link).getByText(linkText())).toBeInTheDocument();
    expect(within(link).getByText(shownTarget)).toBeInTheDocument();
    expect(within(link).queryByText(entry)).not.toBeInTheDocument();
    expect(within(locked).getByText(entry)).toBeInTheDocument();
    expect(other.textContent).toBe("/srv/site/pl\\u200bain");
    expect(screen.getByText(severalText())).toBeInTheDocument();
  });

  it("shows no in-place notice when every file is replaced as a whole", () => {
    wrap(folder([{ path: "/srv/site/plain", ...plain }]));
    expect(screen.queryByText(severalText())).not.toBeInTheDocument();
  });
});

describe("folder upload summary", () => {
  it("names a replace error in the user's language", () => {
    wrap(
      <FolderSummaryDialog
        folderSummary={{
          folderName: "site",
          filesUploaded: 0,
          foldersCreated: 0,
          skipped: [],
          failed: [
            { path: "/srv/site/a", error: "raw", errorCode: "SFTP_REPLACE_LINK_CHANGED" },
          ],
          notAttempted: 0,
        }}
        onClose={vi.fn()}
      />,
    );
    const [entry] = within(screen.getByRole("dialog")).getAllByRole("listitem");
    expect(entry).toHaveTextContent(testI18n.t("errors.SFTP_REPLACE_LINK_CHANGED"));
    expect(entry).not.toHaveTextContent("raw");
  });

  it("names the temporary file a failed replacement left, escaped", () => {
    wrap(
      <FolderSummaryDialog
        folderSummary={{
          folderName: "site",
          filesUploaded: 0,
          foldersCreated: 0,
          skipped: [],
          failed: [
            {
              path: "a",
              error: "raw",
              errorCode: "SFTP_REPLACE_RENAME_FAILED",
              leftoverPath: "/srv/.tmp\u200b",
            },
          ],
          notAttempted: 0,
        }}
        onClose={vi.fn()}
      />,
    );
    const [entry] = within(screen.getByRole("dialog")).getAllByRole("listitem");
    expect(entry).toHaveTextContent("/srv/.tmp\\u200b");
  });
});
