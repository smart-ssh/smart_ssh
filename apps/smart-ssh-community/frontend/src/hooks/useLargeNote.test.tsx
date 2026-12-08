import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { useLargeNote } from "./useLargeNote";

const mockThreshold = vi.fn();
const mockShrink = vi.fn();
vi.mock("../api/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../api/api")>()),
  largeNoteDialogThresholdChars: () => mockThreshold(),
  requestNoteShrink: (id: string) => mockShrink(id),
}));

const wrapper = ({ children }: { children: ReactNode }) => (
  <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>
);

beforeEach(() => {
  mockThreshold.mockReset().mockResolvedValue(5);
  mockShrink.mockReset().mockResolvedValue(undefined);
});

describe("useLargeNote", () => {
  it("is large at exactly the threshold, not one below", async () => {
    const at = renderHook(() => useLargeNote("s1", "abcde"), { wrapper });
    const below = renderHook(() => useLargeNote("s1", "abcd"), { wrapper });
    await waitFor(() => expect(at.result.current.isLarge).toBe(true));
    expect(mockThreshold).toHaveBeenCalledTimes(2);
    expect(below.result.current.isLarge).toBe(false);
  });

  it("counts Unicode scalars, not UTF-16 code units", async () => {
    // 4 emoji = 8 UTF-16 units but 4 scalars, below the threshold of 5.
    const { result } = renderHook(() => useLargeNote("s1", "😀😀😀😀"), { wrapper });
    await waitFor(() => expect(mockThreshold).toHaveBeenCalled());
    await act(async () => {});
    expect(result.current.isLarge).toBe(false);
  });

  it("exposes a failing shrink request as error", async () => {
    mockShrink.mockRejectedValue({ code: "unknown", message: "boom" });
    const { result } = renderHook(() => useLargeNote("s1", "abcde"), { wrapper });
    await act(async () => {
      await result.current.summarizeNow();
    });
    expect(mockShrink).toHaveBeenCalledWith("s1");
    expect(result.current.error).toBeTruthy();
    expect(result.current.requesting).toBe(false);
  });

  it("does nothing without a server id", async () => {
    const { result } = renderHook(() => useLargeNote(null, "abcde"), { wrapper });
    await act(async () => {
      await result.current.summarizeNow();
    });
    expect(mockShrink).not.toHaveBeenCalled();
  });
});
