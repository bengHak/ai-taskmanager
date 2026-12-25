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
    let staleAnchor;
    let staleRequest;
    let pendingRoute = "";
    let historical = true;
    let viewed = false;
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
        const nextSite = conversation?.site ?? "";
        const composer = conversation?.session === "";
        const current = !conversation ? undefined : nextSite === "ChatGPT"
            ? detector.inspectChatTurn(document)
            : detector.inspectOtherTurn(document, nextSite, pendingRoute || conversation.session === session ? previous : undefined);
        // SPA history can move before the previous conversation's DOM disappears.
        // A new, ID-less conversation is scoped to this document and composer.
        const continuing = composer && pendingRoute === location.pathname;
        // URL assignment can fall between the disappearing Stop control and
        // the first action toolbar. The composer node is not stale during that
        // gap. Keep the in-flight evidence until the next observable turn.
        const assigningId = pendingRoute && conversation?.session && previous &&
            (!current || previous.request === current.request);
        let next = conversation?.session ?? "";
        if (composer) {
            if (continuing)
                next = session;
            else if (current?.anchor && current.anchor !== previous?.anchor &&
                current.anchor !== staleAnchor?.deref())
                next = "new:" + crypto.randomUUID();
        }
        if (next !== session) {
            emit("observer.lost");
            if (!assigningId && previous?.anchor) {
                staleAnchor = new WeakRef(previous.anchor);
                staleRequest = previous.request;
            }
            session = next;
            site = nextSite;
            pendingRoute = composer && next ? location.pathname : "";
            if (!assigningId) {
                previous = undefined;
                historical = true;
                viewed = false;
            }
            previousTitle = undefined;
            unknownSince = 0;
            unavailable = false;
            emit("observer.snapshot");
            refresh = true;
        }
        if (!session)
            return;
        if (current?.anchor && current.anchor === staleAnchor?.deref() && current.request === staleRequest)
            return;
        if (current)
            staleAnchor = undefined;
        const label = document.title.replace(/\p{Cc}/gu, " ").trim();
        const title = label && label.toLowerCase() !== site.toLowerCase()
            ? [...label].slice(0, 120).join("")
            : undefined;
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
        const tracksVisit = site === "ChatGPT" || site === "Gemini" || site === "Grok";
        const foreground = tracksVisit &&
            document.visibilityState === "visible" && document.hasFocus();
        if (!changed && !unavailable && !refresh && title === previousTitle &&
            !(foreground && !viewed))
            return;
        viewed = foreground;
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
                viewed: tracksVisit ? viewed : undefined,
                title,
            }
            : { state: current.state, title, viewed: foreground || undefined };
        emit("observer.turn_snapshot", payload);
    }
    if (location.hostname === "gemini.google.com") {
        document.addEventListener("click", event => detector.noteStop(event.target, previous?.anchor), true);
    }
    let scheduled = false;
    function scheduleScan() {
        if (scheduled)
            return;
        scheduled = true;
        setTimeout(() => {
            scheduled = false;
            scan();
        }, 120);
    }
    // pushState/replaceState can assign an ID without a DOM mutation.
    window.navigation?.addEventListener("currententrychange", scheduleScan);
    window.addEventListener("popstate", scheduleScan);
    new MutationObserver(scheduleScan).observe(document.body, {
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
    // A focus/visibility change can happen without a DOM mutation. Only the
    // rendered conversation can carry a positive visit signal.
    window.addEventListener("focus", () => scan());
    document.addEventListener("visibilitychange", () => scan());
    document.addEventListener("freeze", suspend);
    document.addEventListener("resume", resume);
    window.addEventListener("pagehide", suspend);
    window.addEventListener("pageshow", resume);
    attached.aitmRefresh = () => scan(true);
    chrome.runtime.onMessage.addListener((message, sender, respond) => {
        if (sender.id !== chrome.runtime.id)
            return;
        if (message.type === "aitm.visit") {
            scan(true);
        }
        else if (message.type === "aitm.matches") {
            const route = identifyConversation(location.href);
            respond(!!pendingRoute && pendingRoute === location.pathname &&
                route?.session === "" && session === message.session);
        }
        else if (message.type === "aitm.refresh") {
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
