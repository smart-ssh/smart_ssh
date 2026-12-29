import type { Scope } from "../../api/types";

/** The three scope variants of a filter rule, without their payload. */
export type ScopeKind = "global" | "server" | "tag";

/** The variant of `scope`. */
export function scopeKind(scope: Scope): ScopeKind {
  if (scope === "Global") return "global";
  if ("Server" in scope) return "server";
  return "tag";
}

/** The server id of a `Server` scope, otherwise `null`. */
export function scopeServerId(scope: Scope): string | null {
  return typeof scope === "object" && "Server" in scope ? scope.Server : null;
}

/** The tag of a `Tag` scope, otherwise `null`. */
export function scopeTag(scope: Scope): string | null {
  return typeof scope === "object" && "Tag" in scope ? scope.Tag : null;
}

/** Stable string identity of a scope (variant plus payload). */
export function scopeKey(scope: Scope): string {
  const kind = scopeKind(scope);
  if (kind === "server") return `server:${scopeServerId(scope)}`;
  if (kind === "tag") return `tag:${scopeTag(scope)}`;
  return "global";
}
