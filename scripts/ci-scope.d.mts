// Type declarations for ci-scope.mjs (frontend test).
export function decideScope(
  event: string,
  baseRef: string,
  changedFiles: string[],
): { full: boolean; docs_only: boolean };
