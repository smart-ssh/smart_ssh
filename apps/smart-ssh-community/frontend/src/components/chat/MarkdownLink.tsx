import type { ComponentPropsWithoutRef } from "react";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { confirmAction } from "../../api/confirmDialog";
import { Button } from "../ui";

/** The target if `href` is an absolute `http(s)` URL, else `null`. */
function webUrl(href: string | undefined): string | null {
  if (!href) return null;
  try {
    const url = new URL(href);
    return url.protocol === "http:" || url.protocol === "https:" ? url.href : null;
  } catch {
    return null;
  }
}

/** Spec 0012, §3: a link in an AI answer or document. It never navigates the app's window: it is
 * a button without `href`, and a click opens an `http(s)` target in the system browser only after
 * a dialog showed the full URL. Any other target (`mailto:`, `file:`, relative, …) is plain text. */
export function MarkdownLink({
  node: _node,
  href,
  children,
}: ComponentPropsWithoutRef<"a"> & { node?: unknown }) {
  const { t } = useTranslation();
  const url = webUrl(href);
  if (!url) return <span>{children}</span>;
  const open = async () => {
    const confirmed = await confirmAction({
      title: t("chat.openLinkTitle"),
      message: t("chat.openLinkMessage", { url }),
      okLabel: t("chat.openLinkOpen"),
      cancelLabel: t("common.cancel"),
    });
    if (!confirmed) return;
    try {
      await openUrl(url);
    } catch (err) {
      console.error(err);
    }
  };
  return (
    <Button
      variant="bare"
      title={url}
      onClick={() => void open()}
      className="inline cursor-pointer text-left text-accent underline underline-offset-2 [overflow-wrap:anywhere] hover:text-accent-fg-soft"
    >
      {children}
    </Button>
  );
}
