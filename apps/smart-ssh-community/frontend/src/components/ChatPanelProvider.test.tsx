// Issue #1641, Spec 0006 §5b: activity notices and questions of the AI
// provider in the chat. The test i18n runs in German.
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { answerProviderConfirmation, getChatHistory, getChatResync } from "../api/api";
import {
  onChatProviderActivity,
  onChatProviderConfirmation,
  onChatProviderConfirmationSettled,
} from "../api/events";
import type { ProviderActivityDto, ProviderConfirmationOptionDto } from "../api/types";
import { renderChatPanel } from "../test/renderChatPanel";

import "../test/scrollTo";

vi.mock("../api/api", async () => {
  const { anthropicProvider } = await import("../test/fixtures");
  const { createApiMock } = await import("../test/apiMock");
  return createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([anthropicProvider()])),
    answerProviderConfirmation: vi.fn(() => Promise.resolve()),
  });
});

vi.mock("../api/events", async () => (await import("../test/eventsMock")).createEventsMock());

vi.mock("../settings/riskSettings", () => ({
  loadRiskClassifierSettings: vi.fn(() => Promise.resolve({ enabled: false, providerId: null })),
}));

const activity = (over: Partial<ProviderActivityDto> = {}): ProviderActivityDto => ({
  id: "a1",
  kind: "tool",
  title: "Reading file",
  detail: null,
  status: "running",
  ...over,
});

const OPTIONS: ProviderConfirmationOptionDto[] = [
  { id: "once", label: "Allow once", kind: "allowOnce" },
  { id: "chat", label: "Allow for this chat", kind: "allowForChat" },
  { id: "no", label: "Reject", kind: "reject" },
];

async function emit<T>(listener: (h: (p: T) => void) => Promise<unknown>, payload: T) {
  const mocked = vi.mocked(listener as never) as unknown as { mock: { calls: [(p: T) => void][] } };
  await waitFor(() => expect(mocked.mock.calls.length).toBeGreaterThan(0));
  const handler = mocked.mock.calls.at(-1)![0];
  act(() => handler(payload));
}
const sendActivity = (a: ProviderActivityDto) =>
  emit(onChatProviderActivity as never, { sessionId: "session-1", activity: a });
const askConfirmation = (over: Record<string, unknown> = {}) =>
  emit(onChatProviderConfirmation as never, {
    sessionId: "session-1",
    key: "r1",
    title: "Allow tool X?",
    detail: null,
    options: OPTIONS,
    ...over,
  });

describe("provider activity entries", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getChatHistory).mockResolvedValue([]);
  });

  it("an update with the same id changes the entry in place", async () => {
    renderChatPanel();
    await sendActivity(activity());
    await sendActivity(activity({ id: "a2", title: "Other", kind: "plan", status: "pending" }));
    await sendActivity(activity({ status: "completed" }));
    const entries = await screen.findAllByTestId("provider-activity");
    expect(entries).toHaveLength(2);
    expect(entries[0]).toHaveAttribute("data-status", "completed");
    expect(within(entries[0]).getByText("Reading file")).toBeInTheDocument();
    expect(within(entries[0]).getByText("Fertig")).toBeInTheDocument();
    expect(entries[1]).toHaveAttribute("data-status", "pending");
  });

  it("renders stored activity entries after reloading a chat", async () => {
    vi.mocked(getChatHistory).mockResolvedValue([
      { type: "providerActivity", role: "assistant", activity: activity({ status: "failed" }) },
    ] as never);
    renderChatPanel();
    const entry = await screen.findByTestId("provider-activity");
    expect(entry).toHaveAttribute("data-status", "failed");
    expect(within(entry).getByText("Fehlgeschlagen")).toBeInTheDocument();
  });

  it("a live update replaces the entry that came from a re-sync", async () => {
    vi.mocked(getChatResync).mockResolvedValue({
      history: [{ type: "providerActivity", role: "assistant", activity: activity() }],
      pendingProposal: null,
      openProviderConfirmations: [],
    } as never);
    renderChatPanel();
    await sendActivity(activity());
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await sendActivity(activity({ status: "completed" }));
    const entries = await screen.findAllByTestId("provider-activity");
    expect(entries).toHaveLength(1);
    expect(entries[0]).toHaveAttribute("data-status", "completed");
  });

  it("keeps the detail collapsed and shows it as plain text on demand", async () => {
    renderChatPanel();
    await sendActivity(activity({ detail: "see [link](https://evil.example) <b>x</b>" }));
    expect(screen.queryByText(/evil\.example/)).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Details anzeigen" }));
    expect(screen.getByText("see [link](https://evil.example) <b>x</b>")).toBeInTheDocument();
    expect(document.querySelector("a, b")).toBeNull();
  });

  it("isolates the notice title in a bdi element", async () => {
    const title = "abc\u202edef";
    renderChatPanel();
    await sendActivity(activity({ title }));
    const entry = await screen.findByTestId("provider-activity");
    const bdis = Array.from(entry.querySelectorAll("bdi")).map((b) => b.textContent);
    expect(bdis).toEqual([title]);
  });
});

describe("provider confirmation card", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getChatHistory).mockResolvedValue([]);
  });

  it("renders the options; a click answers with request and option id and locks the card", async () => {
    renderChatPanel();
    await askConfirmation({ detail: "It reads /etc" });
    const card = await screen.findByTestId("provider-confirmation");
    expect(within(card).getByText("Allow tool X?")).toBeInTheDocument();
    expect(within(card).getByText("It reads /etc")).toBeInTheDocument();
    expect(within(card).getAllByRole("button")).toHaveLength(3);
    fireEvent.click(within(card).getByRole("button", { name: "Allow once" }));
    expect(answerProviderConfirmation).toHaveBeenCalledWith("session-1", "r1", "once");
    await waitFor(() => expect(within(card).queryAllByRole("button")).toHaveLength(0));
    expect(within(card).getByTestId("provider-confirmation-result")).toHaveTextContent(
      "Du hast gewählt: Allow once",
    );
  });

  it("re-opens the card and shows an error when the answer fails", async () => {
    vi.mocked(answerProviderConfirmation).mockRejectedValueOnce(new Error("boom"));
    renderChatPanel();
    await askConfirmation();
    fireEvent.click(await screen.findByRole("button", { name: "Allow once" }));
    expect(await screen.findByRole("button", { name: "Allow once" })).toBeInTheDocument();
    expect(screen.getByTestId("provider-confirmation")).toHaveAttribute("data-status", "open");
  });

  it("a cancelled request shows 'Cancelled' and offers no buttons", async () => {
    renderChatPanel();
    await askConfirmation();
    await screen.findByTestId("provider-confirmation");
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "r1",
      chosenOptionId: null,
    });
    const card = screen.getByTestId("provider-confirmation");
    await waitFor(() => expect(card).toHaveAttribute("data-status", "cancelled"));
    expect(within(card).queryAllByRole("button")).toHaveLength(0);
    expect(within(card).getByText("Abgebrochen")).toBeInTheDocument();
  });

  it("shows the choice of a settled event", async () => {
    renderChatPanel();
    await askConfirmation();
    await screen.findByTestId("provider-confirmation");
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "r1",
      chosenOptionId: "no",
    });
    await waitFor(() =>
      expect(screen.getByTestId("provider-confirmation-result")).toHaveTextContent("Du hast gewählt: Reject"),
    );
  });

  it("renders markdown links and HTML in provider text as plain text", async () => {
    renderChatPanel();
    await askConfirmation({
      title: "Open [docs](https://evil.example)?",
      detail: "<img src=x onerror=alert(1)> <a href='https://evil.example'>go</a>",
      options: [{ id: "no", label: "**No**", kind: "reject" }],
    });
    const card = await screen.findByTestId("provider-confirmation");
    expect(within(card).getByText("Open [docs](https://evil.example)?")).toBeInTheDocument();
    expect(within(card).getByText(/<img src=x onerror=alert\(1\)>/)).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "**No**" })).toBeInTheDocument();
    expect(card.querySelector("a, img, strong")).toBeNull();
  });

  it("does not cut collapsed text inside a surrogate pair", async () => {
    renderChatPanel();
    await askConfirmation({ detail: `${"a".repeat(239)}😀${"b".repeat(50)}` });
    const card = await screen.findByTestId("provider-confirmation");
    expect(card.textContent).toContain(`${"a".repeat(239)}😀…`);
    expect(card.textContent).not.toMatch(/[\ud800-\udbff](?![\udc00-\udfff])/);
  });

  it("wraps provider texts in bdi, including the chosen label", async () => {
    const rlo = "\u202e";
    renderChatPanel();
    await askConfirmation({
      title: `T${rlo}itle`,
      detail: "Detail",
      options: [{ id: "no", label: `No${rlo}pe`, kind: "reject" }],
    });
    const card = await screen.findByTestId("provider-confirmation");
    const bdis = Array.from(card.querySelectorAll("bdi")).map((b) => b.textContent);
    expect(bdis).toEqual([`T${rlo}itle`, "Detail", `No${rlo}pe`]);
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "r1",
      chosenOptionId: "no",
    });
    await waitFor(() => {
      const result = screen.getByTestId("provider-confirmation-result");
      expect(result.querySelector("bdi")?.textContent).toBe(`No${rlo}pe`);
      expect(result).toHaveTextContent(`Du hast gewählt: No${rlo}pe`);
    });
  });

  it("shows the not-run cue before the title in the foreground colour only while open", async () => {
    renderChatPanel();
    await askConfirmation();
    const card = await screen.findByTestId("provider-confirmation");
    const cue = within(card).getByText(/führt nichts auf dem Server aus|nichts auf dem Server/i);
    const title = within(card).getByText("Allow tool X?");
    expect(cue.compareDocumentPosition(title) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(cue.className).not.toContain("text-fg-subtle");
    expect(cue.className).not.toContain("text-fg-muted");
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "r1",
      chosenOptionId: "once",
    });
    await waitFor(() => expect(card).toHaveAttribute("data-status", "answered"));
    expect(within(card).queryByText(/nichts auf dem Server/i)).toBeNull();
  });

  it("collapses long text", async () => {
    renderChatPanel();
    await askConfirmation({ detail: "x".repeat(1000) });
    const card = await screen.findByTestId("provider-confirmation");
    expect(card.textContent).not.toContain("x".repeat(500));
    fireEvent.click(within(card).getByRole("button", { name: "Mehr anzeigen" }));
    expect(card.textContent).toContain("x".repeat(1000));
  });

  it("focuses the reject option first and the buttons are reachable in order", async () => {
    renderChatPanel();
    await askConfirmation();
    const reject = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
    expect(screen.getByRole("region", { name: "Frage des KI-Anbieters" })).toBeInTheDocument();
  });

  it("does not take focus from the composer when a question appears", async () => {
    renderChatPanel();
    const composer = await screen.findByRole("textbox");
    composer.focus();
    await askConfirmation();
    await screen.findByRole("button", { name: "Reject" });
    expect(document.activeElement).toBe(composer);
  });

  it("focuses the reject option when focus is not in a text field", async () => {
    renderChatPanel();
    (await screen.findByRole("textbox")).blur();
    await askConfirmation();
    const reject = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
  });

  it("moves focus off <body> after an answer", async () => {
    renderChatPanel();
    const composer = await screen.findByRole("textbox");
    await askConfirmation();
    const reject = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
    fireEvent.click(reject);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Reject" })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(composer));
  });

  it("focuses reject again when a failed answer reopens the card and no text field has focus", async () => {
    let rejectAnswer: (e: Error) => void = () => {};
    vi.mocked(answerProviderConfirmation).mockImplementationOnce(
      () => new Promise<void>((_, rej) => (rejectAnswer = rej)),
    );
    renderChatPanel();
    const composer = await screen.findByRole("textbox");
    await askConfirmation();
    const reject = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
    fireEvent.click(reject);
    await waitFor(() => expect(composer).toHaveFocus());
    composer.blur();
    await act(async () => rejectAnswer(new Error("boom")));
    const again = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(again).toHaveFocus());
  });

  it("leaves a focused text field alone when a failed answer reopens the card", async () => {
    let rejectAnswer: (e: Error) => void = () => {};
    vi.mocked(answerProviderConfirmation).mockImplementationOnce(
      () => new Promise<void>((_, rej) => (rejectAnswer = rej)),
    );
    renderChatPanel();
    const composer = await screen.findByRole("textbox");
    await askConfirmation();
    const reject = await screen.findByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
    fireEvent.click(reject);
    await waitFor(() => expect(composer).toHaveFocus());
    await act(async () => rejectAnswer(new Error("boom")));
    await screen.findByRole("button", { name: "Reject" });
    expect(composer).toHaveFocus();
  });

  it("a card without a reject option focuses nothing", async () => {
    renderChatPanel();
    const composer = await screen.findByRole("textbox");
    composer.blur();
    await askConfirmation({ options: OPTIONS.filter((o) => o.kind !== "reject") });
    await screen.findByRole("button", { name: "Allow once" });
    expect(document.body).toHaveFocus();
  });

  it("keeps 'new chat' disabled while the question is open, like a command confirmation", async () => {
    renderChatPanel();
    await askConfirmation();
    await screen.findByTestId("provider-confirmation");
    const newChat = screen.getByRole("button", { name: "Neuer Chat" });
    expect(newChat).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Reject" }));
    await waitFor(() => expect(newChat).toBeEnabled());
  });

  it("ignores a second event with the key of a shown card", async () => {
    renderChatPanel();
    await askConfirmation();
    await askConfirmation({ title: "Duplicate" });
    expect(await screen.findAllByTestId("provider-confirmation")).toHaveLength(1);
    expect(screen.queryByText("Duplicate")).toBeNull();
  });

  it("a settled event for one key never changes the card of another key (race a)", async () => {
    renderChatPanel();
    await askConfirmation({ title: "First" });
    // The provider reuses its request id before the settled event of the
    // first question arrives: the new question has its own key.
    await askConfirmation({ title: "Second", key: "r2" });
    await waitFor(() => expect(screen.getAllByTestId("provider-confirmation")).toHaveLength(2));
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "r1",
      chosenOptionId: "once",
    });
    await waitFor(() => {
      const [first, second] = screen.getAllByTestId("provider-confirmation");
      expect(first).toHaveAttribute("data-status", "answered");
      expect(second).toHaveAttribute("data-status", "open");
    });
    fireEvent.click(
      within(screen.getAllByTestId("provider-confirmation")[1]).getByRole("button", { name: "Reject" }),
    );
    expect(answerProviderConfirmation).toHaveBeenCalledWith("session-1", "r2", "no");
  });

  it("a settled event for an unknown key is ignored", async () => {
    renderChatPanel();
    await askConfirmation();
    await emit(onChatProviderConfirmationSettled as never, {
      sessionId: "session-1",
      key: "other",
      chosenOptionId: null,
    });
    await screen.findByTestId("provider-confirmation");
    expect(screen.getByTestId("provider-confirmation")).toHaveAttribute("data-status", "open");
  });

  it("a re-sync that lost the cancel of A and the request of B closes A and shows B (race b)", async () => {
    renderChatPanel();
    await askConfirmation({ title: "Question A" });
    await screen.findByTestId("provider-confirmation");
    vi.mocked(getChatResync).mockResolvedValue({
      history: [],
      pendingProposal: null,
      openProviderConfirmations: [{ key: "r2", title: "Question B", detail: null, options: OPTIONS }],
    } as never);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(screen.getAllByTestId("provider-confirmation")).toHaveLength(2));
    const [a, b] = screen.getAllByTestId("provider-confirmation");
    expect(a).toHaveAttribute("data-status", "cancelled");
    expect(b).toHaveAttribute("data-status", "open");
    fireEvent.click(within(b).getByRole("button", { name: "Reject" }));
    expect(answerProviderConfirmation).toHaveBeenCalledWith("session-1", "r2", "no");
  });

  it("a re-sync cancels an open card the backend no longer holds open", async () => {
    renderChatPanel();
    await askConfirmation();
    await screen.findByTestId("provider-confirmation");
    vi.mocked(getChatResync).mockResolvedValue({
      history: [],
      pendingProposal: null,
      openProviderConfirmations: [],
    } as never);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() =>
      expect(screen.getByTestId("provider-confirmation")).toHaveAttribute("data-status", "cancelled"),
    );
    expect(screen.getByRole("button", { name: "Neuer Chat" })).toBeEnabled();
  });

  it("a re-sync keeps an open card the backend still holds open", async () => {
    renderChatPanel();
    await askConfirmation();
    await screen.findByTestId("provider-confirmation");
    vi.mocked(getChatResync).mockClear();
    vi.mocked(getChatResync).mockResolvedValue({
      history: [],
      pendingProposal: null,
      openProviderConfirmations: [{ key: "r1", title: "Allow tool X?", detail: null, options: OPTIONS }],
    } as never);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(getChatResync).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByTestId("provider-confirmation")).toHaveAttribute("data-status", "open"));
  });
});
