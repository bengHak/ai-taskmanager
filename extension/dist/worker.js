"use strict";
importScripts("sites.js");
const ALLOWED_ORIGIN = {
    ChatGPT: "https://chatgpt.com",
    Claude: "https://claude.ai",
    Gemini: "https://gemini.google.com",
    Grok: "https://grok.com",
};
let browserPort;
function listenForCommands(profile) {
    if (browserPort)
        return;
    const port = chrome.runtime.connectNative("org.aitm.bridge");
    browserPort = port;
    port.onDisconnect.addListener(() => {
        void chrome.runtime.lastError;
        if (browserPort === port)
            browserPort = undefined;
    });
    // Composer URLs are shared by every new chat. Ask the isolated content
    // script for its document-specific binding before focusing or refreshing.
    async function matchesTarget(tab, source, session) {
        const route = tab.url && identifyConversation(tab.url);
        if (!route || route.site + " · " + profile.slice(0, 8) !== source)
            return false;
        if (route.session)
            return route.session === session;
        if (tab.id === undefined || tab.discarded || !session.startsWith("new:"))
            return false;
        return (await chrome.tabs.sendMessage(tab.id, { type: "aitm.matches", session })
            .catch(() => false)) === true;
    }
    async function findTabs(url, source, session) {
        const candidates = await chrome.tabs.query({ url });
        const matches = await Promise.all(candidates.map(t => matchesTarget(t, source, session)));
        return candidates.filter((_, index) => matches[index]);
    }
    port.onMessage.addListener(async (command) => {
        let ok = command.kind === "ping";
        let tab;
        if (ok && Array.isArray(command.target)) {
            const [source, session] = command.target;
            try {
                const matches = chrome.runtime.getManifest().content_scripts?.[0]?.matches;
                if (matches) {
                    const tabs = await findTabs(matches, source, session);
                    tab = !tabs.length ? "missing" : tabs.some(t => !t.discarded) ? "matching" : "discarded";
                }
            }
            catch { /* Older or restricted profiles can still answer the bridge ping. */ }
        }
        let prompt;
        let focus_issue;
        const supported = command.kind === "focus" ||
            command.kind === "focus_tab" ||
            command.kind === "prompt" ||
            command.kind === "refresh" ||
            command.kind === "reopen";
        if (supported && command.expires_at > Date.now()) {
            try {
                const script = chrome.runtime.getManifest().content_scripts?.[0];
                const allowed = script?.matches;
                if (!allowed)
                    throw Error("missing sites");
                const isTarget = (tab) => matchesTarget(tab, command.source, command.session);
                const refreshTab = async (tabId) => {
                    const response = await chrome.tabs
                        .sendMessage(tabId, { type: "aitm.refresh" })
                        .catch(() => undefined);
                    if (!response?.observing && script?.js) {
                        await chrome.scripting.executeScript({
                            target: { tabId },
                            files: script.js,
                        });
                    }
                };
                const focusWindow = async (windowId) => {
                    const window = await chrome.windows.get(windowId);
                    return chrome.windows.update(windowId, {
                        focused: true,
                        ...(window.state === "minimized" ? { state: "normal" } : {}),
                    });
                };
                const observed = command.kind === "focus_tab"
                    ? await chrome.tabs.get(command.tab).catch(() => undefined)
                    : undefined;
                if (command.kind === "focus_tab") {
                    focus_issue = !observed ? "tab_missing" : "conversation_changed";
                }
                const tabs = command.kind === "focus_tab"
                    ? (observed && await isTarget(observed) ? [observed] : [])
                    : await findTabs(allowed, command.source, command.session);
                tabs.sort((a, b) => Number(b.active) - Number(a.active) ||
                    (b.lastAccessed ?? 0) - (a.lastAccessed ?? 0));
                const id = tabs[0]?.id;
                if (command.kind === "prompt") {
                    for (const { id, discarded } of tabs) {
                        if (command.expires_at <= Date.now())
                            break;
                        if (id === undefined || discarded)
                            continue;
                        const response = await chrome.tabs.sendMessage(id, {
                            type: "aitm.prompt",
                            session: command.session,
                            request: command.request,
                        }).catch(() => undefined);
                        if (!response?.text)
                            continue;
                        const current = await chrome.tabs.get(id).catch(() => undefined);
                        if (current && await isTarget(current) && command.expires_at > Date.now()) {
                            prompt = response;
                            ok = true;
                            break;
                        }
                    }
                }
                else if (command.kind === "refresh") {
                    if (!tabs.length) {
                        focus_issue = "tab_missing";
                    }
                    else {
                        const live = tabs.filter((tab) => tab.id !== undefined && !tab.discarded);
                        if (!live.length) {
                            focus_issue = "tab_discarded";
                        }
                        else {
                            for (const tab of live) {
                                if (command.expires_at <= Date.now())
                                    break;
                                if (tab.id === undefined)
                                    continue;
                                await refreshTab(tab.id);
                                const current = await chrome.tabs.get(tab.id).catch(() => undefined);
                                if (current && await isTarget(current)) {
                                    ok = true;
                                }
                            }
                            if (ok)
                                void enqueue(drain).catch(() => { });
                        }
                    }
                }
                else if (command.kind === "reopen") {
                    const url = typeof command.url === "string" ? command.url : "";
                    const route = url ? identifyConversation(url) : undefined;
                    const validUrl = !!route && !!route.session &&
                        route.session === command.session &&
                        route.site + " · " + profile.slice(0, 8) === command.source &&
                        new URL(url).origin === ALLOWED_ORIGIN[route.site];
                    if (validUrl && command.expires_at > Date.now()) {
                        if (id !== undefined) {
                            const wasDiscarded = !!tabs[0]?.discarded;
                            const tab = await chrome.tabs.update(id, { active: true });
                            if (!tab)
                                throw Error("closed tab");
                            focus_issue = "window_unavailable";
                            await focusWindow(tab.windowId);
                            if (!wasDiscarded) {
                                await refreshTab(id).catch(() => { });
                            }
                            const current = await chrome.tabs.get(id);
                            ok = current.active && await isTarget(current);
                            if (ok)
                                void enqueue(drain).catch(() => { });
                        }
                        else {
                            focus_issue = "window_unavailable";
                            let created = await chrome.tabs
                                .create({ url, active: true })
                                .catch(() => undefined);
                            if (created?.windowId !== undefined) {
                                await focusWindow(created.windowId).catch(() => { });
                            }
                            else if (!created) {
                                const win = await chrome.windows.create({ url, focused: true });
                                created = win?.tabs?.[0];
                            }
                            ok = created?.id !== undefined;
                        }
                    }
                }
                else if (id !== undefined &&
                    command.expires_at > Date.now() &&
                    await isTarget(await chrome.tabs.get(id))) {
                    focus_issue = "tab_missing";
                    const tab = await chrome.tabs.update(id, { active: true });
                    if (!tab)
                        throw Error("closed tab");
                    focus_issue = "window_unavailable";
                    await focusWindow(tab.windowId);
                    // The update can resolve before Chrome reports the new window
                    // focus. Verify fresh state without activating the tab twice.
                    for (let attempt = 0; attempt < 6 && Date.now() < command.expires_at; attempt++) {
                        const [window, current] = await Promise.all([
                            chrome.windows.get(tab.windowId), chrome.tabs.get(id),
                        ]);
                        if (current.windowId !== tab.windowId || !await isTarget(current)) {
                            focus_issue = "conversation_changed";
                            break;
                        }
                        if (window.focused && current.active) {
                            ok = true;
                            break;
                        }
                        await new Promise(resolve => setTimeout(resolve, 40));
                    }
                }
            }
            catch {
                ok = false;
            }
        }
        if (port === browserPort)
            port.postMessage({ ok, tab, prompt, focus_issue: ok ? undefined : focus_issue });
    });
    port.postMessage({ op: "listen", profile });
}
let serial = Promise.resolve();
function enqueue(fn) {
    const result = serial.then(fn);
    serial = result.catch(() => { });
    return result;
}
async function drain() {
    const { queue = [] } = (await chrome.storage.local.get("queue"));
    while (queue.length) {
        const reply = await chrome.runtime.sendNativeMessage("org.aitm.bridge", queue[0]);
        if (!reply?.ok)
            throw Error(reply?.error || "Collector unavailable");
        queue.shift();
        await chrome.storage.local.set({ queue });
    }
}
chrome.runtime.onMessage.addListener((event, sender, respond) => {
    if (!sender.url || sender.tab?.id === undefined || !event.event_id)
        return;
    // pagehide can refer to the previous conversation during SPA navigation.
    const site = event.source_id;
    if (new URL(sender.url).origin !== ALLOWED_ORIGIN[site])
        return;
    const tab = sender.tab.id;
    const key = "tab" + tab;
    // Chrome can leave a tab active in an unfocused window. Capture its window
    // state at receipt, before a slow native delivery can delay the queue.
    const focused = event.payload?.viewed && sender.tab.active
        ? chrome.windows.get(sender.tab.windowId).then(w => w.focused, () => false)
        : false;
    void enqueue(async () => {
        if (event.payload?.viewed)
            event.payload.viewed = await focused;
        const stored = await chrome.storage.local.get(["profile", "queue", key]);
        const profile = stored.profile ?? crypto.randomUUID();
        const queue = stored.queue ?? [];
        const last = stored[key];
        event.source_id = site + " · " + profile.slice(0, 8);
        event.observer_id = profile + "-" + tab;
        queue.push(event);
        // Navigation can deliver the previous document's pagehide after the new
        // document's snapshot. Keep the current document as the tab-close target.
        const isCurrent = !last ||
            event.epoch > last.epoch ||
            (event.epoch === last.epoch && event.seq > last.seq);
        await chrome.storage.local.set(isCurrent ? { profile, queue, [key]: event } : { profile, queue });
        listenForCommands(profile);
        await drain();
    }).then(() => respond(true), () => respond(false));
    return true;
});
// The window may regain focus while its selected tab remains unchanged.
async function visitActiveTab(windowId) {
    if (windowId === chrome.windows.WINDOW_ID_NONE)
        return;
    const url = chrome.runtime.getManifest().content_scripts?.[0]?.matches;
    if (!url)
        return;
    const [tab] = await chrome.tabs.query({ windowId, active: true, url });
    if (tab?.id !== undefined && tab.url && identifyConversation(tab.url))
        await chrome.tabs.sendMessage(tab.id, { type: "aitm.visit" });
}
chrome.windows.onFocusChanged.addListener(id => void visitActiveTab(id).catch(() => { }));
chrome.tabs.onActivated.addListener(({ windowId }) => void visitActiveTab(windowId).catch(() => { }));
chrome.tabs.onRemoved.addListener((tab) => {
    void enqueue(async () => {
        const key = "tab" + tab;
        const stored = await chrome.storage.local.get([key, "queue"]);
        const last = stored[key];
        if (last && last.kind !== "observer.lost") {
            const queue = stored.queue ?? [];
            // Closing the tab ends its document epoch. A late pagehide retains
            // the old epoch and cannot conflict with or supersede this event.
            queue.push({
                ...last,
                event_id: crypto.randomUUID(),
                epoch: last.epoch + 1,
                seq: 0,
                kind: "observer.lost",
                observed_at: new Date().toISOString(),
                payload: undefined,
            });
            await chrome.storage.local.set({ queue });
        }
        await chrome.storage.local.remove(key);
        const allowed = chrome.runtime.getManifest().content_scripts?.[0]?.matches;
        if (allowed && !(await chrome.tabs.query({ url: allowed })).length) {
            browserPort?.disconnect();
            browserPort = undefined;
        }
        await drain();
    }).catch(() => { });
});
chrome.alarms.create("deliver", { periodInMinutes: 1 });
chrome.alarms.onAlarm.addListener(() => {
    void enqueue(drain).catch(() => { });
});
async function attachExistingTabs() {
    const scripts = chrome.runtime.getManifest().content_scripts?.[0];
    if (!scripts?.matches || !scripts.js)
        return;
    const files = scripts.js;
    const tabs = await chrome.tabs.query({ url: scripts.matches });
    await Promise.allSettled(tabs.map(async (tab) => {
        if (tab.id === undefined || tab.discarded)
            return;
        const response = await chrome.tabs
            .sendMessage(tab.id, { type: "aitm.refresh" })
            .catch(() => undefined);
        if (!response?.observing) {
            await chrome.scripting.executeScript({
                target: { tabId: tab.id },
                files,
            });
        }
    }));
}
// Register lifecycle listeners synchronously so an installation or update wakes
// the service worker even when no content script is connected yet.
chrome.runtime.onInstalled.addListener(() => void attachExistingTabs().catch(() => { }));
chrome.runtime.onStartup.addListener(() => void attachExistingTabs().catch(() => { }));
