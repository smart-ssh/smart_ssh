import type { TFunction } from "i18next";
import type { ProviderType } from "../api/types";

/** Display label of a provider type. A provider kind contributed by the
 * embedding application has no translated name: its kind id is shown. */
export function providerTypeLabel(
  t: TFunction,
  providerType: ProviderType,
  extensionKind: string | null,
): string {
  switch (providerType) {
    case "openai":
      return t("aiProvider.providerTypes.openai");
    case "anthropic":
      return t("aiProvider.providerTypes.anthropic");
    case "generic_openai_compatible":
      return t("aiProvider.providerTypes.generic_openai_compatible");
    case "ollama":
      return t("aiProvider.providerTypes.ollama");
    case "extension":
      return extensionKind ?? providerType;
  }
}
