"use strict";
// Shared by the isolated content script and the MV3 worker. An empty session
// denotes a composer route. Only a rendered turn can create a temporary binding.
function identifyConversation(rawUrl) {
    if (!URL.canParse(rawUrl))
        return;
    const url = new URL(rawUrl);
    if (url.protocol !== "https:" || url.username || url.password)
        return;
    const sites = {
        "chatgpt.com": ["ChatGPT", /^\/c\/([a-zA-Z0-9-]+)\/?$/],
        "gemini.google.com": [
            "Gemini",
            /^\/(?:u\/\d+\/)?app\/([a-zA-Z0-9_-]+)\/?$/,
            /^\/(?:u\/\d+\/)?app\/?$/,
        ],
        "claude.ai": ["Claude", /^\/chat\/([a-zA-Z0-9-]+)\/?$/],
        "grok.com": [
            "Grok",
            /^\/c(?:hat)?\/([a-zA-Z0-9-]+)\/?$/,
            /^\/(?:chat\/?)?$/,
        ],
    };
    if (!Object.hasOwn(sites, url.host))
        return;
    const [site, path, composer] = sites[url.host];
    if (composer?.test(url.pathname))
        return { site, session: "" };
    const session = url.pathname.match(path)?.[1];
    if (session && session.length <= 128)
        return { site, session };
}
