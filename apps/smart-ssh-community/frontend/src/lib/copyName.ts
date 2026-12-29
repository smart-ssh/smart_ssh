import type { TFunction } from "i18next";
import type { ServerDto } from "../api/types";

/** Issue #1620: name of a duplicate — "<name> (copy)", then "(copy 2)",
 * "(copy 3)" … — the first one not yet used by a server in the same group. */
export function copyName(
  t: TFunction,
  source: Pick<ServerDto, "name" | "groupId">,
  servers: ReadonlyArray<Pick<ServerDto, "name" | "groupId">>,
): string {
  const taken = new Set(
    servers.filter((s) => (s.groupId ?? null) === (source.groupId ?? null)).map((s) => s.name),
  );
  let name = t("serverForm.copyName", { name: source.name });
  for (let n = 2; taken.has(name); n++) {
    name = t("serverForm.copyNameN", { name: source.name, n });
  }
  return name;
}
