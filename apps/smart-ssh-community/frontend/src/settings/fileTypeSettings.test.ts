import { describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invokeMock(...args) }));

const { appForFileName, isValidExtension, loadFileTypeApps, normalizeExtension,
  pickFileTypeProgram,
  removeFileTypeProgram,
} = await import(
  "./fileTypeSettings"
);

describe("normalizeExtension", () => {
  it("lowercases and adds a leading dot if missing", () => {
    expect(normalizeExtension("CONF")).toBe(".conf");
    expect(normalizeExtension(".Log")).toBe(".log");
    expect(normalizeExtension("  .txt  ")).toBe(".txt");
  });

  it("returns an empty string for an empty/whitespace-only input", () => {
    expect(normalizeExtension("")).toBe("");
    expect(normalizeExtension("   ")).toBe("");
  });
});

describe("isValidExtension", () => {
  it("follows the backend rule", () => {
    for (const ok of ["conf", ".CONF", " .log "]) expect(isValidExtension(ok)).toBe(true);
    for (const bad of ["", " ", ".", "a.b", "a/b", "a\\b", "a b", "a\nb", "a\u0007"]) {
      expect(isValidExtension(bad), JSON.stringify(bad)).toBe(false);
    }
  });
});

describe("loadFileTypeApps", () => {
  it("reads the list from the backend, not from the settings store", async () => {
    invokeMock.mockResolvedValue({});
    await loadFileTypeApps();
    expect(invokeMock).toHaveBeenCalledWith("list_file_type_programs");
  });

  it("returns an empty object when nothing is stored", async () => {
    invokeMock.mockResolvedValue(undefined);
    expect(await loadFileTypeApps()).toEqual({});
  });

  it("normalizes stored keys and keeps only non-empty string values", async () => {
    invokeMock.mockResolvedValue({ CONF: "/usr/bin/code", ".log": "", "  ": "/bin/x" });
    expect(await loadFileTypeApps()).toEqual({ ".conf": "/usr/bin/code" });
  });

  it("treats a non-object (e.g. an array) as if nothing were stored", async () => {
    invokeMock.mockResolvedValue([".conf", "/usr/bin/code"]);
    expect(await loadFileTypeApps()).toEqual({});
  });

  it("ignores a non-string value (corrupted settings.json)", async () => {
    invokeMock.mockResolvedValue({ ".conf": 42 });
    expect(await loadFileTypeApps()).toEqual({});
  });
});

describe("the program of a file type (issue #2111)", () => {
  it("is chosen only through the backend picker, which gets no path", async () => {
    invokeMock.mockResolvedValue("/usr/bin/code");
    expect(await pickFileTypeProgram(".conf", "Select")).toBe("/usr/bin/code");
    expect(invokeMock).toHaveBeenCalledWith("pick_file_type_program", {
      extension: ".conf",
      title: "Select",
    });
  });

  it("returns null when the picker was cancelled", async () => {
    invokeMock.mockResolvedValue(null);
    expect(await pickFileTypeProgram(".conf", "Select")).toBeNull();
  });

  it("is removed through the backend", async () => {
    invokeMock.mockResolvedValue(null);
    await removeFileTypeProgram(".conf");
    expect(invokeMock).toHaveBeenCalledWith("remove_file_type_program", { extension: ".conf" });
  });
});

describe("appForFileName", () => {
  const apps = { ".conf": "/usr/bin/code", ".log": "/usr/bin/less" };

  it("finds the app for a matching extension", () => {
    expect(appForFileName(apps, "nginx.conf")).toBe("/usr/bin/code");
  });

  it("is case-insensitive on the extension", () => {
    expect(appForFileName(apps, "nginx.CONF")).toBe("/usr/bin/code");
  });

  it("returns null when there is no mapping for the extension", () => {
    expect(appForFileName(apps, "readme.md")).toBeNull();
  });

  it("returns null for a file without an extension", () => {
    expect(appForFileName(apps, "Makefile")).toBeNull();
  });

  it("uses the whole name of a dotfile as its key (.bashrc)", () => {
    expect(appForFileName({ ".bashrc": "/usr/bin/code" }, ".bashrc")).toBe("/usr/bin/code");
    expect(appForFileName({ ".bashrc": "/usr/bin/code" }, ".BashRC")).toBe("/usr/bin/code");
    expect(appForFileName(apps, ".bashrc")).toBeNull();
  });

  it("uses the last extension of a dotfile with a further one (.env.local → .local)", () => {
    expect(appForFileName({ ".local": "/usr/bin/code", ".env": "/x" }, ".env.local")).toBe("/usr/bin/code");
  });

  it("returns null for a name with no dot (README)", () => {
    expect(appForFileName({ ".readme": "/x", readme: "/y" }, "README")).toBeNull();
  });
});
