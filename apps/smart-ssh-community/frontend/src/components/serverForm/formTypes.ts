import type { useConnectionTest } from "./useConnectionTest";
import type { useIdentityFile } from "./useIdentityFile";
import type { useServerDelete } from "./useServerDelete";
import type { useServerFormModel } from "./useServerFormModel";

/** Tabs of the server form that are part of the form itself (extension tabs use `ext:<id>`). */
export type ServerTab = "general" | "connection" | "security" | "notes";

// The state objects handed from `ServerForm` to the tab and dialog components
// are the return types of their hooks.
export type ServerModel = ReturnType<typeof useServerFormModel>;
export type ConnectionTestState = ReturnType<typeof useConnectionTest>;
export type ServerDeleteState = ReturnType<typeof useServerDelete>;
export type IdentityFileState = ReturnType<typeof useIdentityFile>;
