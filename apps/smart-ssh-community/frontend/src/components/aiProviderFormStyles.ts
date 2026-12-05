import { FIELD_CONTROL_CLASS } from "./ui";

/** Spec 0056, part 3: shared design tokens for the AI provider forms instead
 * of ad-hoc class chains per field.
 *
 * `FIELD_CLASS` is deliberately free of layout classes (margin, width): Tailwind
 * resolves conflicting utilities by stylesheet order, not by their order in
 * `className`, so a call site could never override them. Each call site sets
 * spacing and width itself. */
export const CARD_CLASS = "border border-border bg-surface/40 p-4";
/** Input/select styling shared with the other forms (`FIELD_CONTROL_CLASS`). */
export const FIELD_CLASS = FIELD_CONTROL_CLASS;
