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

export const FRONTEND_ONLY: Record<string, string>;
export const COMPUTED_CODE_SITES: Record<string, { reason: string; codes: string[]; mapping?: { file: string; fn: string } }>;
export const RUST_ONLY: Record<string, string>;
export function parseStrConsts(src: string): Map<string, string>;
export function parseCodeLists(src: string, consts: Map<string, string>, file: string): CodeEntry[];
export function parseTestCodes(src: string, consts: Map<string, string>, file?: string): CodeEntry[];
export function parseWithCodeCalls(
  src: string,
  consts: Map<string, string>,
  file: string,
  computedSites?: Record<string, { reason: string; codes: string[]; mapping?: { file: string; fn: string } }>,
  usedSites?: Set<string> | null,
): CodeEntry[];
export function parseMappedCodes(
  src: string,
  fnName: string,
  consts: Map<string, string>,
  file: string,
): Set<string>;
export function checkMappings(
  files: { file: string; src: string }[],
  consts: Map<string, string>,
  computedSites?: Record<string, { reason: string; codes: string[]; mapping?: { file: string; fn: string } }>,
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
