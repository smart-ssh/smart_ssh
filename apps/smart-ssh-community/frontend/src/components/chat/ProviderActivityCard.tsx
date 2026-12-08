import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { ProviderActivityDto, ProviderActivityKindDto } from "../../api/types";
import { Button, Icon, type IconName } from "../ui";
import { ProviderText } from "./ProviderText";

const KIND_ICON: Record<ProviderActivityKindDto, IconName> = {
  tool: "sliders",
  plan: "notes",
  thought: "chat",
  notice: "info",
};

/** Issue #1641 (Spec 0006 §5b): one compact line for an activity notice of the
 * AI provider — icon per kind, title, status; the detail is collapsible. All
 * texts are untrusted and shown as plain text. */
export function ProviderActivityCard({ activity }: { activity: ProviderActivityDto }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const failed = activity.status === "failed";
  return (
    <div
      className="border border-border bg-surface px-3 py-1.5 text-xs text-fg-muted"
      data-testid="provider-activity"
      data-status={activity.status}
    >
      <div className="flex items-center gap-2">
        <Icon name={KIND_ICON[activity.kind]} label={t(`chat.providerActivity.kind.${activity.kind}`)} />
        <span className="min-w-0 flex-1 break-words font-medium text-fg-soft"><bdi>{activity.title}</bdi></span>
        <span className={failed ? "shrink-0 text-warning-fg-soft" : "shrink-0 text-fg-subtle"}>
          {t(`chat.providerActivity.status.${activity.status}`)}
        </span>
        {activity.detail !== null && (
          <Button
            variant="ghost"
            size="sm"
            iconOnly
            aria-expanded={open}
            aria-label={open ? t("chat.providerActivity.hideDetail") : t("chat.providerActivity.showDetail")}
            onClick={() => setOpen((v) => !v)}
            className="shrink-0"
          >
            <Icon name={open ? "chev-u" : "chev-d"} />
          </Button>
        )}
      </div>
      {open && activity.detail !== null && (
        <ProviderText text={activity.detail} className="mt-1 text-fg-subtle" />
      )}
    </div>
  );
}
