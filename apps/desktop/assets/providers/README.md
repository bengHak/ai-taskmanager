# Embedded provider artwork

Source inspected on 2026-12-25 in the installed Orca 1.4.321 macOS application, under
`Contents/Resources/app.asar.unpacked/out/renderer/assets/`. The packaged
`app.asar/LICENSE` is reproduced in [ORCA-LICENSE.txt](ORCA-LICENSE.txt).
These marks identify the respective products. The software license does not
grant ownership of their marks or imply endorsement.

| Desktop asset | Orca AgentIcon-BJd7c_Co.js key | Representation |
| --- | --- | --- |
| anthropic | claude / claude-agent-teams | agent-catalog-BDJPCURa.js D, #D97757 |
| openai | codex | catalog w, currentColor |
| copilot | copilot | catalog y, currentColor |
| xai | grok | catalog b, currentColor |
| opencode | opencode / opencode2 | catalog x, currentColor and 28% fill |
| google, deepseek, qwen, mistral | gemini, dsh, qwen-code, mistral-vibe | original PNG bytes |
| kimi, minimax, hermes, openclaw | kimi, minimax-code, hermes, openclaw | original PNG bytes |
| antigravity, cursor | antigravity, cursor | original PNGs from devin-CRWpHIr8.js e and t |
| perplexity, meta, generic, orca | no corresponding provider vector | previous AITM fallbacks |

The first five SVGs preserve the original path coordinates and view boxes.
All ten PNGs (64px, except Kimi at 28px) are byte-identical to the
[upstream icons](https://github.com/stablyai/orca/tree/bb63c51fcef010f8138309417938479f0afe2c6c/src/shared/agent-icons)
at the installed build commit and the decoded PNG payloads in the renderer.
The upstream [MIT notice](https://github.com/stablyai/orca/blob/bb63c51fcef010f8138309417938479f0afe2c6c/LICENSE)
is included with the packaged app. No separate license was found in that
asset directory. GPUI decodes these bundled images once and retains their
palette. No installed copy of Orca or network connection is needed.

The Orca app mark is only a source fallback. A known model determines the
provider, including when a different client hosts the session. Muse is a
separate agent and is not a generic Meta model mark.
