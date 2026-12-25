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
                node.closest(".conversation-container[id], [id^='response-']")?.id ||
                fallback || crypto.randomUUID();
            domIds.set(node, id);
        }
        return id;
    }
    // The Stop control can precede the reply. Match whole button labels,
    // never user or assistant text.
    const stopGeneration = [
        "Stop generating", "Stop response", "Stop generating response",
        "대답 생성 중지", "생성 중지", "응답 중지", "응답 생성 중지", "답변 생성 중지",
        "生成を停止", "回答の生成を停止", "停止生成", "停止回應", "停止回复",
        "Detener generación", "Detener respuesta", "Generierung stoppen",
        "Antwort stoppen", "Arrêter la génération", "Arrêter la réponse",
    ].map(label => 'button[aria-label="' + label + '"]').join(",");
    const replySelectors = {
        Gemini: {
            user: "user-query",
            reply: "model-response",
            stop: 'button[data-test-id="stop-button"],button.stop,' + stopGeneration,
            done: [
                "message-actions copy-button button",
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
            stop: 'button[data-testid="stop-button"],button[data-testid="stop-generating"],button[data-testid="composer-stop"],' + stopGeneration,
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
    const cancelled = new WeakSet();
    const geminiGenerating = new WeakSet();
    let pendingGemini;
    function noteStop(target, anchor) {
        if (anchor && target instanceof Element && target.closest(replySelectors.Gemini.stop))
            cancelled.add(anchor);
    }
    function inspectOtherTurn(root, site, prior) {
        const rules = replySelectors[site];
        if (!rules)
            return;
        // A stop control belongs to the newest submission, even before its reply
        // mounts. Never reuse the preceding answer's completion controls.
        const users = rules.user ? [...root.querySelectorAll(rules.user)] : [];
        const user = users.at(-1);
        const last = [...root.querySelectorAll(rules.reply)].at(-1);
        const reply = user && last && !(user.compareDocumentPosition(last) & Node.DOCUMENT_POSITION_FOLLOWING)
            ? undefined : last;
        const anchor = user ?? reply;
        if (!anchor)
            return;
        // Gemini swaps a provisional user-query for a server-backed element.
        // Retain the run only in the same slot of the same conversation. A new
        // submission after the old question must always get a separate run.
        if (site === "Gemini" && user) {
            const before = users.at(-2);
            const preceding = before && observedId(before);
            const pending = pendingGemini;
            if (pending && prior?.anchor === pending.anchor && prior.state !== "ready" &&
                !pending.anchor.isConnected && pending.preceding === preceding) {
                domIds.set(user, prior.request);
                if (geminiGenerating.has(pending.anchor))
                    geminiGenerating.add(user);
                if (cancelled.has(pending.anchor))
                    cancelled.add(user);
            }
            pendingGemini = user.closest(".conversation-container[id]")?.id
                ? undefined : { anchor: user, preceding };
        }
        const request = observedId(anchor);
        const result = reply ? observedId(reply, request) : "";
        const stop = root.querySelector(rules.stop);
        if (site === "Gemini" && stop && user)
            geminiGenerating.add(user);
        if (reply?.getAttribute("data-is-streaming") === "true" ||
            reply?.getAttribute("aria-busy") === "true" ||
            stop)
            return { anchor, request, result, state: "generating" };
        // Grok places the assistant article and its action toolbar side by side.
        // Scope the toolbar to this one response, never the whole transcript.
        const grokRow = site === "Grok" && reply?.closest('[id^="response-"]');
        const toolbar = grokRow && grokRow.querySelectorAll(rules.reply).length === 1
            ? grokRow.querySelector('[data-testid="response-footer-actions"]')
            : null;
        // Hidden Gemini tabs can leave the markdown animation paused (and
        // message-actions unmounted) until the tab becomes visible. Require a
        // generation we actually observed on this turn, a committed answer,
        // and the end of Stop with the regular composer available.
        const row = site === "Gemini" && reply?.closest(".conversation-container[id]");
        const resumedComposer = row && row.id && user && row.contains(user) &&
            geminiGenerating.has(user) && prior?.request === request &&
            !cancelled.has(user) && !row.querySelector('[role="alert"],model-response-error') &&
            reply?.querySelector("message-content[id] .markdown[id]:not(:empty)") &&
            root.querySelector('speech-dictation-mic-button button:enabled:not([aria-disabled="true"])');
        if (reply?.querySelector(rules.done) || toolbar?.querySelector(rules.done) || resumedComposer) {
            // The same element can acquire its final server ID mid-stream.
            // Keep the request stable but deduplicate the answer across reloads.
            const finalId = reply?.getAttribute("data-message-id") || reply?.id ||
                (row && row.id) || (grokRow && grokRow.id) || result;
            return { anchor, request, result: finalId, state: "ready" };
        }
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
    return { inspectChatTurn, inspectOtherTurn, precedesCurrentTurn, chatPrompt, noteStop };
}
