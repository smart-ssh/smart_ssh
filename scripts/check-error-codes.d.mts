// Type declarations for check-error-codes.mjs, imported by a frontend test.

export interface CodeEntry {
  code: string;
  where: string;
}

export interface Mismatch {
  kind: string;
  name: string;
  where: string;
}

type ComputedSite = {
  reason: string;
  codes: string[];
  mapping?: { file: string; fn: string };
  callers?: { fn: string; arg: number };
};

export const FRONTEND_ONLY: Record<string, string>;
export const COMPUTED_CODE_SITES: Record<string, ComputedSite>;
export const RUST_ONLY: Record<string, string>;
export function parseStrConsts(src: string): Map<string, string>;
export function collectStrConsts(files: { file: string; src: string }[]): Map<string, string> & {
  clashes(): Mismatch[];
};
export function parseCodeLists(src: string, consts: Map<string, string>, file: string): CodeEntry[];
export function parseTestCodes(src: string, consts: Map<string, string>, file?: string): CodeEntry[];
export function parseWithCodeCalls(
  src: string,
  consts: Map<string, string>,
  file: string,
  computedSites?: Record<string, ComputedSite>,
  usedSites?: Set<string> | null,
): CodeEntry[];
export function parseMappedCodes(
  src: string,
  fnName: string,
  consts: Map<string, string>,
  file: string,
): Set<string>;
export function parseCallerCodes(
  src: string,
  fnName: string,
  arg: number,
  consts: Map<string, string>,
  file: string,
): Set<string>;
export function checkMappings(
  files: { file: string; src: string }[],
  consts: Map<string, string>,
  computedSites?: Record<string, ComputedSite>,
): Mismatch[];
export function parseCodeLiterals(src: string): Set<string>;
export function parseFrontendCodes(src: string, file?: string): CodeEntry[];
export function findMismatches(input: {
  rust: CodeEntry[];
  mentioned: Set<string>;
  frontend: CodeEntry[];
  frontendOnly?: Record<string, string>;
  rustOnly?: Record<string, string>;
}): Mismatch[];
export function checkRepo(root?: string): {
  problems: Mismatch[];
  counts: { rust: number; frontend: number };
};
