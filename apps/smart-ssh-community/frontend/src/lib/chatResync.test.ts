import { describe, expect, it } from "vitest";
import type { ChatItem } from "../components/ChatPanel";
import { mergeResyncedItems } from "./chatResync";

const error: ChatItem = {
  type: "error",
  id: "e1",
  message: "send failed",
  code: null,
};
const user: ChatItem = { type: "user", id: "u1", text: "hi" };
const rebuiltUser: ChatItem = { type: "user", id: "u2", text: "hi" };

const ALL: ReadonlySet<string> = new Set(["u1", "e1", "u3"]);

const card = (id: string): ChatItem => ({
  type: "providerConfirmation",
  id,
  requestId: `req-${id}`,
  title: "t",
  detail: null,
  options: [],
  status: "open",
  chosenOptionId: null,
});

const actionCard = (id: string, over: Partial<Extract<ChatItem, { type: "action" }>> = {}): ChatItem =>
  ({
    type: "action",
    id,
    actionId: `act-${id}`,
    action: { type: "SuggestCommand", command: "ls" },
    decision: "AutoExec",
    responded: false,
    previousNoteContent: null,
    usesStoredSudoPassword: false,
    previousFile: null,
    targetName: null,
    riskAssessment: null,
    riskSecondOpinionPending: false,
    secondOpinionUnavailable: false,
    startedAt: null,
    origin: null,
    autoExecRules: [],
    ...over,
  }) as unknown as ChatItem;

describe("mergeResyncedItems cards added after the request (issue #1823)", () => {
  it("keeps a provider card added after the request open", () => {
    const merged = mergeResyncedItems([card("c1")], [], null, [], new Set());
    expect(merged[0]).toMatchObject({ status: "open" });
  });

  it("still cancels a provider card that existed before the request", () => {
    const merged = mergeResyncedItems([card("c1")], [], null, [], new Set(["c1"]));
    expect(merged[0]).toMatchObject({ status: "cancelled" });
  });

  it("carries an action card added after the request that would otherwise be dropped", () => {
    const pending = actionCard("a1", { decision: { Confirm: { reason: "x" } } as never });
    expect(mergeResyncedItems([pending], [], null, [], new Set())).toEqual([pending]);
  });

  it("drops an unanswered action card that existed before the request", () => {
    const pending = actionCard("a1", { decision: { Confirm: { reason: "x" } } as never });
    expect(mergeResyncedItems([pending], [], null, [], new Set(["a1"]))).toEqual([]);
  });

  it("drops a trailing running AutoExec card that existed before the request", () => {
    const h1 = { ...card("h1"), type: "user", text: "hi" } as unknown as ChatItem;
    const running = actionCard("a1");
    expect(mergeResyncedItems([h1, running], [h1], null, [], new Set(["h1", "a1"])).map((i) => i.id)).toEqual(["h1"]);
  });

  it("does not duplicate the card for the pending proposal", () => {
    const pending = actionCard("a1", { decision: { Confirm: { reason: "x" } } as never });
    expect(mergeResyncedItems([pending], [actionCard("a2")], "act-a1", [], new Set()).map((i) => i.id)).toEqual(["a2"]);
  });
});

describe("mergeResyncedItems live-only items (issue #1041)", () => {
  it("keeps an error card after the re-sync", () => {
    const merged = mergeResyncedItems([user, error], [rebuiltUser], null, [], ALL);
    expect(merged.map((i) => i.type)).toEqual(["user", "error"]);
  });

  it("shows the error card exactly once after two re-syncs", () => {
    const first = mergeResyncedItems([user, error], [rebuiltUser], null, [], ALL);
    const second = mergeResyncedItems(
      first,
      [{ ...rebuiltUser, id: "u3" }],
      null,
      [],
      ALL,
    );
    expect(second.filter((i) => i.type === "error")).toHaveLength(1);
    expect(second.filter((i) => i.type === "user")).toHaveLength(1);
  });

  it("does not duplicate history items", () => {
    const merged = mergeResyncedItems([user], [rebuiltUser], null, [], ALL);
    expect(merged).toEqual([rebuiltUser]);
  });
});
