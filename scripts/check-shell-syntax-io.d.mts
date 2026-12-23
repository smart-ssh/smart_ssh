/** Problems in one rustc dep-info file: environment dependencies and inputs other than the crate's `.rs` files. */
export function findViolations(depInfo: string, crateDir?: string, root?: string): string[];
