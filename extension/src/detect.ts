type SiteObservation =
  | {
      request: string;
      result: string;
      state: "generating" | "ready" | "submitted";
    }
  | undefined;

function createTurnDetector() {
  // Inspect only UI state and stable message IDs. Never read prompt or response text.
  function inspectChatTurn(root: Document): SiteObservation {
    const active = !!root.querySelector('[data-testid="stop-button"]');
    const block = [
      ...root.querySelectorAll<HTMLElement>("[data-talvt-turn-state]"),
    ].at(-1);
    if (block) {
      const unit = (role: string) =>
        block.querySelector<HTMLElement>(
          '[data-chatgpt-search-unit-key$=":' + role + '"]',
        );
      const request =
        unit("user")?.dataset.chatgptSearchMessageIds?.split(",")[0];
      if (!request) return;
      const result =
        unit("assistant")?.dataset.chatgptSearchMessageIds?.split(",")[0] || "";
      const state = block.dataset.talvtTurnState;
      if (state === "complete" && result)
        return { request, result, state: "ready" };
      if (state === "in_progress" || active)
        return { request, result, state: "generating" };
      return;
    }
    const turns = [
      ...root.querySelectorAll<HTMLElement>(
        '[data-testid^="conversation-turn-"],[data-turn-id]',
      ),
    ];
    const user = turns
      .filter(
        (t) =>
          t.dataset.turn === "user" ||
          t.querySelector('[data-message-author-role="user"]'),
      )
      .at(-1);
    const request =
      user?.dataset.turnId ||
      user?.querySelector<HTMLElement>("[data-message-id]")?.dataset.messageId;
    if (!user || !request) return;
    const reply = turns
      .slice(turns.indexOf(user) + 1)
      .filter(
        (t) =>
          t.dataset.turn === "assistant" ||
          t.querySelector('[data-message-author-role="assistant"]'),
      )
      .at(-1);
    const complete = reply?.querySelector(
      '[data-testid="copy-turn-action-button"]',
    );
    return {
      request,
      result: reply?.dataset.turnId || request,
      state: active ? "generating" : complete ? "ready" : "submitted",
    };
  }

  const domIds = new WeakMap<Element, string>();

  // A document-local identity is used where a provider omits a stable response ID.
  // Such requests intentionally remain separate across tab reloads.
  function observedId(node: Element): string {
    const stable = node.getAttribute("data-message-id") || node.id;
    if (stable) return stable;
    let id = domIds.get(node);
    if (!id) {
      id = crypto.randomUUID();
      domIds.set(node, id);
    }
    return id;
  }
  const replySelectors = {
    Gemini: {
      reply: "model-response",
      stop: 'button[data-test-id="stop-button"],button.stop',
      done: 'button[data-test-id="copy-button"],button[aria-label="Copy response"],button[aria-label="응답 복사"]',
    },
    Claude: {
      reply: "[data-is-streaming],.font-claude-response",
      stop: 'button[aria-label="Stop response"],button[aria-label="응답 중지"]',
      done: 'button[data-testid="action-bar-copy"],button[aria-label="Copy"]',
    },
    Grok: {
      reply:
        '[data-message-author-role="assistant"],[data-testid="assistant-message"]',
      stop: 'button[aria-label="Stop generating"],button[aria-label="생성 중지"]',
      done: 'button[aria-label="Copy response"],button[data-testid="copy-message"]',
    },
  } as const;

  function inspectOtherTurn(root: Document, site: string): SiteObservation {
    const rules = replySelectors[site as keyof typeof replySelectors];
    if (!rules) return;
    const last = Array.from(root.querySelectorAll(rules.reply)).at(-1);
    if (!last) return;
    const id = observedId(last);
    if (
      last.getAttribute("data-is-streaming") === "true" ||
      root.querySelector(rules.stop)
    )
      return { request: id, result: id, state: "generating" };
    if (last.querySelector(rules.done))
      return { request: id, result: id, state: "ready" };
    return;
  }

  function precedesCurrentTurn(
    root: Document,
    site: string,
    previous: string,
    current: string,
  ): boolean {
    let ids: (string | undefined)[];
    if (site === "ChatGPT") {
      const units = [
        ...root.querySelectorAll<HTMLElement>(
          '[data-chatgpt-search-unit-key$=":user"]',
        ),
      ];
      ids = units.length
        ? units.map((u) => u.dataset.chatgptSearchMessageIds?.split(",")[0])
        : [
            ...root.querySelectorAll<HTMLElement>(
              '[data-testid^="conversation-turn-"],[data-turn-id]',
            ),
          ]
            .filter(
              (t) =>
                t.dataset.turn === "user" ||
                t.querySelector('[data-message-author-role="user"]'),
            )
            .map(
              (t) =>
                t.dataset.turnId ||
                t.querySelector<HTMLElement>("[data-message-id]")?.dataset
                  .messageId,
            );
    } else {
      const rules = replySelectors[site as keyof typeof replySelectors];
      if (!rules) return false;
      ids = [...root.querySelectorAll(rules.reply)].map(observedId);
    }
    const index = ids.indexOf(previous);
    return index >= 0 && ids.indexOf(current) > index;
  }

  return { inspectChatTurn, inspectOtherTurn, precedesCurrentTurn };
}
