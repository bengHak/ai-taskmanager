"use strict";
function createTurnDetector() {
    // The automatic observer reads UI state and stable message IDs.
    function turnUserId(user) {
        return user.dataset.turnId ||
            user.querySelector("[data-message-id]")?.dataset.messageId;
    }
    function chatPrompt(root, request) {
        if (inspectChatTurn(root)?.request !== request)
            return;
        const unit = [...root.querySelectorAll('[data-chatgpt-search-unit-key$=":user"]')].find((u) => u.dataset.chatgptSearchMessageIds?.split(",")[0] === request);
        const turn = unit ?? [...root.querySelectorAll('[data-testid^="conversation-turn-"],[data-turn-id]')].find((t) => turnUserId(t) === request && (t.dataset.turn === "user" ||
            t.querySelector('[data-message-author-role="user"]')));
        const text = turn?.querySelector('[data-user-message-bubble] [data-thread-reading-passage], ' +
            '[data-user-message-bubble] .whitespace-pre-wrap, ' +
            '[data-message-author-role="user"] .whitespace-pre-wrap')?.textContent?.replace(/\r\n?/g, "\n").trim();
        if (!text)
            return;
        const clean = [...text].filter((ch) => ch === "\n" || ch === "\t" || !/\p{Cc}/u.test(ch)).join("");
        const encoder = new TextEncoder();
        let preview = "";
        let bytes = 0;
        let count = 0;
        for (const { segment } of new Intl.Segmenter().segment(clean)) {
            const size = encoder.encode(segment).length;
            if (count >= 512 || bytes + size > 2048)
                break;
            preview += segment;
            bytes += size;
            count++;
        }
        if (preview.trim())
            return { text: preview, truncated: preview !== clean };
    }
    function inspectChatTurn(root) {
        const active = !!root.querySelector('[data-testid="stop-button"]');
        const block = [
            ...root.querySelectorAll("[data-talvt-turn-state]"),
        ].at(-1);
        if (block) {
            const unit = (role) => block.querySelector('[data-chatgpt-search-unit-key$=":' + role + '"]');
            const request = unit("user")?.dataset.chatgptSearchMessageIds?.split(",")[0];
            if (!request)
                return;
            const result = unit("assistant")?.dataset.chatgptSearchMessageIds?.split(",")[0] || "";
            const state = block.dataset.talvtTurnState;
            if (state === "complete" && result)
                return { request, result, state: "ready" };
            if (state === "in_progress" || active)
                return { request, result, state: "generating" };
            return;
        }
        const turns = [
            ...root.querySelectorAll('[data-testid^="conversation-turn-"],[data-turn-id]'),
        ];
        const user = turns
            .filter((t) => t.dataset.turn === "user" ||
            t.querySelector('[data-message-author-role="user"]'))
            .at(-1);
        if (!user)
            return;
        const request = turnUserId(user);
        if (!request)
            return;
        const reply = turns
            .slice(turns.indexOf(user) + 1)
            .filter((t) => t.dataset.turn === "assistant" ||
            t.querySelector('[data-message-author-role="assistant"]'))
            .at(-1);
        const complete = reply?.querySelector('[data-testid="copy-turn-action-button"]');
        return {
            request,
            result: reply?.dataset.turnId || request,
            state: active ? "generating" : complete ? "ready" : "submitted",
        };
    }
    const domIds = new WeakMap();
    // A document-local identity is used where a provider omits a stable response ID.
    // Such requests intentionally remain separate across tab reloads.
    function observedId(node) {
        const stable = node.getAttribute("data-message-id") || node.id;
        if (stable)
            return stable;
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
            done: [
                'button[data-test-id="copy-button"]',
                'button[aria-label="Copy response"]',
                'button[aria-label="응답 복사"]',
                'button[aria-label="回答をコピー"]',
                'button[aria-label="复制回答"]',
                'button[aria-label="複製回覆"]',
                'button[aria-label="Copiar respuesta"]',
                'button[aria-label="Antwort kopieren"]',
                'button[aria-label="Copier la réponse"]',
            ].join(","),
        },
        Claude: {
            reply: "[data-is-streaming],.font-claude-response",
            stop: [
                'button[aria-label="Stop response"]',
                'button[aria-label="응답 중지"]',
                'button[aria-label="応答を停止"]',
                'button[aria-label="停止回复"]',
                'button[aria-label="停止回應"]',
                'button[aria-label="Detener respuesta"]',
                'button[aria-label="Antwort stoppen"]',
                'button[aria-label="Arrêter la réponse"]',
            ].join(","),
            done: [
                'button[data-testid="action-bar-copy"]',
                'button[aria-label="Copy"]',
                'button[aria-label="복사"]',
                'button[aria-label="コピー"]',
                'button[aria-label="复制"]',
                'button[aria-label="複製"]',
                'button[aria-label="Copiar"]',
                'button[aria-label="Kopieren"]',
                'button[aria-label="Copier"]',
            ].join(","),
        },
        Grok: {
            reply: '[data-message-author-role="assistant"],[data-testid="assistant-message"]',
            stop: [
                'button[aria-label="Stop generating"]',
                'button[aria-label="생성 중지"]',
                'button[aria-label="生成を停止"]',
                'button[aria-label="停止生成"]',
                'button[aria-label="Detener generación"]',
                'button[aria-label="Generierung stoppen"]',
                'button[aria-label="Arrêter la génération"]',
            ].join(","),
            done: [
                'button[aria-label="Copy response"]',
                'button[data-testid="copy-message"]',
                'button[aria-label="응답 복사"]',
                'button[aria-label="回答をコピー"]',
                'button[aria-label="复制回答"]',
                'button[aria-label="複製回覆"]',
                'button[aria-label="Copiar respuesta"]',
                'button[aria-label="Antwort kopieren"]',
                'button[aria-label="Copier la réponse"]',
            ].join(","),
        },
    };
    function inspectOtherTurn(root, site) {
        const rules = replySelectors[site];
        if (!rules)
            return;
        const last = Array.from(root.querySelectorAll(rules.reply)).at(-1);
        if (!last)
            return;
        const id = observedId(last);
        if (last.getAttribute("data-is-streaming") === "true" ||
            root.querySelector(rules.stop))
            return { request: id, result: id, state: "generating" };
        if (last.querySelector(rules.done))
            return { request: id, result: id, state: "ready" };
        return;
    }
    function precedesCurrentTurn(root, site, previous, current) {
        let ids;
        if (site === "ChatGPT") {
            const units = [
                ...root.querySelectorAll('[data-chatgpt-search-unit-key$=":user"]'),
            ];
            ids = units.length
                ? units.map((u) => u.dataset.chatgptSearchMessageIds?.split(",")[0])
                : [
                    ...root.querySelectorAll('[data-testid^="conversation-turn-"],[data-turn-id]'),
                ]
                    .filter((t) => t.dataset.turn === "user" ||
                    t.querySelector('[data-message-author-role="user"]'))
                    .map(turnUserId);
        }
        else {
            const rules = replySelectors[site];
            if (!rules)
                return false;
            ids = [...root.querySelectorAll(rules.reply)].map(observedId);
        }
        const index = ids.indexOf(previous);
        return index >= 0 && ids.indexOf(current) > index;
    }
    return { inspectChatTurn, inspectOtherTurn, precedesCurrentTurn, chatPrompt };
}
