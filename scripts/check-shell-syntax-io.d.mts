export interface CrateFiles {
  files: Set<string>;
  problems: string[];
}
/** The target triples the product is built for. */
export const SHIPPED_TARGETS: string[];
/** Realpaths of the crate's regular files, plus problems with symlinks and unrepresentable names. */
export function listCrateFiles(root?: string, crateDir?: string): CrateFiles;
/** Problems in one rustc dep-info file: environment dependencies, unknown lines and inputs other than the crate's `.rs` files. */
export function findViolations(depInfo: string, options: { files: Set<string>; root?: string }): string[];
/** The triples of `targets` whose standard library is not installed. */
export function missingTargets(targets: string[], root?: string): string[];
/** Cargo configs below the repository root, as paths relative to it. */
export function nestedCargoConfigs(root?: string): string[];
export function runCheck(root?: string, options?: { targets?: string[] }): { problems: string[]; depInfoCount: number };
export function main(argv?: string[], options?: { targets?: string[] }): void;
