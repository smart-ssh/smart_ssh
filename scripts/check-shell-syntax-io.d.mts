export interface CrateFiles {
  files: Set<string>;
  problems: string[];
}
/** Realpaths of the crate's regular files, plus problems with symlinks and unrepresentable names. */
export function listCrateFiles(root?: string, crateDir?: string): CrateFiles;
/** Problems in one rustc dep-info file: environment dependencies, unknown lines and inputs other than the crate's `.rs` files. */
export function findViolations(depInfo: string, options: { files: Set<string>; root?: string }): string[];
/** `cfg` predicates other than test, feature and debug_assertions. */
export function findCfgViolations(source: string): string[];
export function runCheck(root?: string): { problems: string[]; depInfoCount: number };
