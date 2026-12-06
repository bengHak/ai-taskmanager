"use strict";
(() => {
    let site = "";
    const attached = globalThis;
    if (attached.aitmRefresh) {
        attached.aitmRefresh();
        return;
    }
    const detector = createTurnDetector();
    const epoch = Date.now();
    let seq = 0;
    let session = "";
    let previous;
    let historical = true;
    let unknownSince = 0;
    let unavailable = false;
    let previousTitle;
    function emit(kind, payload) {
        if (!session)
            return;
        const request = previous?.request ?? "";
        void chrome.runtime
            .sendMessage({
            schema_version: 1,
            event_id: crypto.randomUUID(),
            source_id: site,
            session_id: session,
            epoch,
            seq: ++seq,
            observed_at: new Date().toISOString(),
            request_id: request,
            run_id: request,
            evidence: "화면 관측",
            kind,
            payload,
        })
            .catch(() => { });
    }
    let suspended = false;
    function scan(refresh = false) {
        if (suspended)
            return;
        const conversation = identifyConversation(location.href);
        const next = conversation?.session ?? "";
        if (next !== session) {
            emit("observer.lost");
            session = next;
            site = conversation?.site ?? "";
            previous = undefined;
            previousTitle = undefined;
            historical = true;
            unknownSince = 0;
            unavailable = false;
            emit("observer.snapshot");
        }
        if (!session)
            return;
        const label = document.title.replace(/\p{Cc}/gu, " ").trim();
        const title = label && label.toLowerCase() !== site.toLowerCase()
            ? [...label].slice(0, 120).join("")
            : undefined;
        const current = site === "ChatGPT"
            ? detector.inspectChatTurn(document)
            : detector.inspectOtherTurn(document, site);
        if (!current) {
            unknownSince ||= Date.now();
            if (!unavailable && Date.now() - unknownSince > 30000) {
                emit("observer.lost");
                unavailable = true;
            }
            return;
        }
        const changed = previous?.request !== current.request ||
            previous?.state !== current.state ||
            previous?.result !== current.result;
        unknownSince = 0;
        if (!changed && !unavailable && !refresh && title === previousTitle)
            return;
        // A completed turn discovered on attachment may already be old. A turn
        // following a still-visible predecessor, or observed in flight, is new.
        if (changed) {
            historical =
                current.state === "ready" &&
                    (!previous ||
                        (previous.request !== current.request &&
                            !detector.precedesCurrentTurn(document, site, previous.request, current.request)));
        }
        unavailable = false;
        previous = current;
        previousTitle = title;
        const payload = current.state === "ready"
            ? {
                state: current.state,
                result_id: current.result || current.request,
                historical,
                title,
            }
            : { state: current.state, title };
        emit("observer.turn_snapshot", payload);
    }
    let scheduled = false;
    new MutationObserver(() => {
        if (scheduled)
            return;
        scheduled = true;
        setTimeout(() => {
            scheduled = false;
            scan();
        }, 120);
    }).observe(document.body, {
        subtree: true,
        childList: true,
        attributes: true,
    });
    function suspend() {
        if (!suspended)
            emit("observer.lost");
        suspended = true;
    }
    function resume() {
        suspended = false;
        scan(true);
    }
    document.addEventListener("freeze", suspend);
    document.addEventListener("resume", resume);
    window.addEventListener("pagehide", suspend);
    window.addEventListener("pageshow", resume);
    attached.aitmRefresh = () => scan(true);
    chrome.runtime.onMessage.addListener((message, sender, respond) => {
        if (sender.id !== chrome.runtime.id)
            return;
        if (message.type === "aitm.refresh") {
            suspended = false;
            scan(true);
            respond({ observing: true });
        }
        else if (message.type === "aitm.prompt") {
            const route = identifyConversation(location.href);
            if (!suspended && route?.site === "ChatGPT" && route.session === message.session &&
                typeof message.request === "string") {
                respond(detector.chatPrompt(document, message.request));
            }
        }
    });
    scan();
    // A current turn snapshot also repairs changes missed during a pause or restart.
    setInterval(() => scan(true), 15000);
})();
