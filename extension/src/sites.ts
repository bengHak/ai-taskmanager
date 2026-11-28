// Shared by the isolated content script and the MV3 worker. Only canonical
// conversation paths are eligible for observation and tab activation.
function identifyConversation(
  rawUrl: string,
): { site: string; session: string } | undefined {
  const url = new URL(rawUrl);
  if (url.protocol !== "https:") return;
  const sites: Record<string, [string, RegExp]> = {
    "chatgpt.com": ["ChatGPT", /^\/c\/([a-zA-Z0-9-]+)\/?$/],
    "gemini.google.com": [
      "Gemini",
      /^\/(?:u\/\d+\/)?app\/([a-zA-Z0-9_-]+)\/?$/,
    ],
    "claude.ai": ["Claude", /^\/chat\/([a-zA-Z0-9-]+)\/?$/],
    "grok.com": ["Grok", /^\/c(?:hat)?\/([a-zA-Z0-9-]+)\/?$/],
  };
  const rule = sites[url.host];
  const session = rule && url.pathname.match(rule[1])?.[1];
  return session ? { site: rule[0], session } : undefined;
}
