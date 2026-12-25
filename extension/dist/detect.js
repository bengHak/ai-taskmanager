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
                return { anchor: block, request, result, state: "ready" };
            if (state === "in_progress" || active)
                return { anchor: block, request, result, state: "generating" };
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
            anchor: user,
            result: reply?.dataset.turnId || request,
            state: active ? "generating" : complete ? "ready" : "submitted",
        };
    }
    const domIds = new WeakMap();
    // A document-local identity is used where a provider omits a stable response ID.
    // Such requests intentionally remain separate across tab reloads.
    function observedId(node, fallback) {
        let id = domIds.get(node);
        if (!id) {
            id = node.getAttribute("data-message-id") || node.id ||
                node.closest(".conversation-container[id], [data-scroll-anchor-root][id^='response-']")?.id ||
                fallback || crypto.randomUUID();
            domIds.set(node, id);
        }
        return id;
    }
    const replySelectors = {
        Gemini: {
            user: "user-query",
            reply: "model-response",
            stop: 'button[data-test-id="stop-button"],button.stop,button[aria-label="Stop response"]',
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
            user: "",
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
            user: '[data-message-author-role="user"],[data-testid="user-message"]',
            reply: '[data-message-author-role="assistant"],[data-testid="assistant-message"]',
            stop: [
                'button[data-testid="stop-button"]',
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
                'button[data-testid="copy-response"]',
                '[role="toolbar"] button[aria-label="Copy"]',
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
        // A stop control belongs to the newest submission, even before its reply
        // mounts. Never reuse the preceding answer's completion controls.
        const user = rules.user ? [...root.querySelectorAll(rules.user)].at(-1) : undefined;
        const last = [...root.querySelectorAll(rules.reply)].at(-1);
        const reply = user && last && !(user.compareDocumentPosition(last) & Node.DOCUMENT_POSITION_FOLLOWING)
            ? undefined : last;
        const anchor = user ?? reply;
        if (!anchor)
            return;
        const request = observedId(anchor);
        const result = reply ? observedId(reply, request) : "";
        if (reply?.getAttribute("data-is-streaming") === "true" ||
            reply?.getAttribute("aria-busy") === "true" ||
            root.querySelector(rules.stop))
            return { anchor, request, result, state: "generating" };
        if (reply?.querySelector(rules.done))
            return { anchor, request, result, state: "ready" };
        if (user && !reply)
            return { anchor, request, result, state: "submitted" };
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
            const users = rules.user ? [...root.querySelectorAll(rules.user)] : [];
            ids = (users.length ? users : [...root.querySelectorAll(rules.reply)]).map(node => observedId(node));
        }
        const index = ids.indexOf(previous);
        return index >= 0 && ids.indexOf(current) > index;
    }
    return { inspectChatTurn, inspectOtherTurn, precedesCurrentTurn, chatPrompt };
}
