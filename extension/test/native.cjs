// Use a temporary Chrome profile and collector. Windows Verify starts with the
// release ZIP and invokes Register now in the extracted desktop app.
const { chromium } = require("playwright-core");
const { spawn, spawnSync, execFileSync } = require("node:child_process");
const { generateKeyPairSync, createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const assert = require("node:assert/strict");
const { setTimeout: delay } = require("node:timers/promises");

async function eventually(label, predicate, timeout = 15000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await delay(100);
  }
  throw Error("Timed out waiting for " + label);
}

function installTestExtension(root, dir) {
  const extension = path.join(dir, "extension");
  fs.mkdirSync(extension);
  const manifest = JSON.parse(
    fs.readFileSync(path.join(root, "extension/manifest.json")),
  );
  const key = generateKeyPairSync("rsa", {
    modulusLength: 2048,
  }).publicKey.export({ type: "spki", format: "der" });
  manifest.key = key.toString("base64");
  const id = createHash("sha256")
    .update(key)
    .digest("hex")
    .slice(0, 32)
    .replace(/[0-9a-f]/g, (digit) =>
      String.fromCharCode(97 + parseInt(digit, 16)),
    );
  fs.writeFileSync(
    path.join(extension, "manifest.json"),
    JSON.stringify(manifest),
  );
  for (const folder of ["dist", "icons", "_locales"]) {
    fs.cpSync(path.join(root, "extension", folder), path.join(extension, folder), {
      recursive: true,
    });
  }
  return { id, extension };
}

async function probeNativeHost(worker) {
  return worker.evaluate(async () => {
    try {
      return await Promise.race([
        chrome.runtime.sendNativeMessage("org.aitm.bridge", {}).then((reply) => ({ answered: reply?.ok === false })),
        new Promise((resolve) => setTimeout(() => resolve({ error: "No native reply within 8 seconds" }), 8000)),
      ]);
    } catch (error) {
      return { error: error.message };
    }
  });
}

async function test() {
  const root = path.resolve(__dirname, "../..");
  const win = process.platform === "win32";
  const archive = process.argv[2];
  if (win) assert(archive, "Pass the Windows x64 distribution ZIP");
  const dir = fs.mkdtempSync(
    path.join(win ? fs.realpathSync.native(os.tmpdir()) : "/tmp", "aitm-browser-"),
  );
  const profile = path.join(dir, "profile");
  const env = { ...process.env, AITM_AUTO_DISCOVERY: "0", AITM_HOME: path.join(dir, "collector") };
  if (!win) env.HOME = dir;
  const filename = (name) => name + (win ? ".exe" : "");
  const installed = path.join(dir, win ? "AITM Windows x64" : "bin");
  const localAppData = path.join(dir, "local-app-data");
  const manifestPath = path.join(localAppData, "AITM", "NativeMessagingHosts", "org.aitm.bridge.json");
  const windowsEnv = { ...env, LOCALAPPDATA: localAppData, APPDATA: dir, HOME: dir, AITM_LOCALE: "en", AITM_DISABLE_UPDATE_CHECK: "1" };
  const windows = (action, ...args) =>
    execFileSync("powershell.exe", [
      "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
      "-File", path.join(__dirname, "windows-package.ps1"),
      "-Action", action, "-Package", installed, ...args,
    ], {
      env: windowsEnv,
      timeout: 120000,
      encoding: "utf8",
    }).trim();
  const bin = (name) => path.join(installed, filename(name));
  const cli = (...args) =>
    execFileSync(bin("aitm"), args, {
      env,
      timeout: 5000,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
  const snapshot = () => JSON.parse(cli("snapshot"));
  const read = (id) => snapshot().sessions.find((s) => s.id === id);
  const configure = (...args) =>
    execFileSync(
      "python3",
      [path.join(root, "scripts/configure.py"), "chrome", ...args],
      { env: { ...env, HOME: dir }, encoding: "utf8" },
    );
  let ctx,
    desktop,
    daemon,
    failed = false,
    registered = false;
  async function startDaemon() {
    daemon = spawn(bin("aitm-daemon"), [], { env, stdio: "ignore" });
    await eventually("collector startup", () => {
      if (daemon.exitCode !== null)
        throw Error("Collector exited with " + daemon.exitCode);
      if (!fs.existsSync(path.join(env.AITM_HOME, "ipc.key"))) return false;
      try {
        snapshot();
        return true;
      } catch {
        return false;
      }
    });
  }
  async function stopDaemon() {
    if (!daemon || daemon.exitCode !== null || daemon.signalCode !== null)
      return;
    const stopped = new Promise((resolve) => daemon.once("exit", resolve));
    daemon.kill();
    await stopped;
  }
  const chatTurn = (n, ready) =>
    `<div data-talvt-turn-state="${ready ? "complete" : "busy"}">
       <div data-chatgpt-search-unit-key="a:0:user" data-chatgpt-search-message-ids="user-${n}">
         <div data-user-message-bubble><div data-thread-reading-passage>TEST-USER-PROMPT-${n}</div></div>
         <button>TEST-EDIT-CONTROL</button>
       </div>
       ${ready ? `<div data-chatgpt-search-unit-key="a:2:assistant" data-chatgpt-search-message-ids="answer-${n}">TEST-ASSISTANT-REPLY</div>` : '<button data-testid="stop-button">Stop</button>'}
     </div>`;
  const conversationTitle = win ? "First packaged Chrome session" : "브라우저 테스트 대화";
  const conversationHtml = (turn) => `<title>${conversationTitle}</title><body>${turn}</body>`;
  try {
    let extension, id;
    fs.mkdirSync(installed);
    if (win) {
      fs.mkdirSync(localAppData);
      execFileSync("tar.exe", ["-xf", path.resolve(archive), "-C", installed], { timeout: 60000 });
      extension = path.join(installed, "extension");
      const readme = fs.readFileSync(path.join(installed, "README.txt"), "utf8");
      const steps = readme.split("Optional Chrome registration with Python 3")[0];
      let position = 0;
      for (const text of [
        "Start AITM.cmd",
        "Preview AITM Monitor.cmd",
        "select Explorer to see nine sample sessions",
        "Skip for now",
        "Settings > Connections > How to Connect Chrome",
        "chrome://extensions, enable Developer mode, and click Load unpacked",
        "extension/ folder",
        "32-character ID",
        "Chrome extension ID (32 chars)",
        "Register now",
        "Open or reload a chat tab in ChatGPT, Claude, Gemini, or Grok",
        "Explorer in AITM and look for the session",
      ]) {
        const next = steps.indexOf(text, position);
        assert(next >= 0, `README first-use instructions missing: ${text}`);
        position = next + text.length;
      }
      assert.doesNotMatch(steps, /configure\.py|Python/);
      assert.match(readme, /py configure\.py chrome --binary aitm\.exe --extension-id YOUR_ID --register/);
      assert.match(readme, /\.\\aitm\.exe chrome unregister/);
      assert.match(readme, /remove the AITM extension/);
      assert.match(readme, /reload the extension/);
      assert.match(readme, /py configure\.py claude --binary aitm\.exe --output aitm-hooks\.json/);
      assert.match(readme, /--settings and the full path to aitm-hooks\.json/);
      assert(fs.statSync(path.join(installed, "configure.py")).isFile());
      const { version } = JSON.parse(fs.readFileSync(path.join(extension, "manifest.json")));
      assert.equal(cli("--version").trim(), `aitm ${version}`);
      assert.match(cli("tool-calls", "--help"), /aitm tool-calls --stats\b/);
      for (const args of [
        ["--stats", "--tool", "Bash", "--status", "failed"],
        ["--tool", "Bash", "--status", "failed", "--stats"],
      ]) {
        const rejected = spawnSync(bin("aitm"), ["tool-calls", ...args, "--json"], {
          env, timeout: 5000, encoding: "utf8",
        });
        assert.ifError(rejected.error);
        assert.ok(rejected.status > 0);
        assert.equal(rejected.stdout, "");
        assert.match(rejected.stderr, /--stats cannot be combined with list-only options: --tool, --status/);
      }
      const digest = createHash("sha256").update(fs.readFileSync(archive)).digest("hex");
      console.log(`Packaged CLI help and stats option guard passed for ${path.basename(archive)} (SHA-256 ${digest}).`);
      console.log(windows("Doctor"));
      console.log(`Checked the shipped README and extracted AITM ${version} to a path with spaces.`);
    } else {
      for (const name of ["aitm", "aitm-daemon"])
        fs.copyFileSync(path.join(root, "target/debug", filename(name)), bin(name));
      ({ extension, id } = installTestExtension(root, dir));
    }
    await startDaemon();
    if (!win) {
      const configured = configure(
        "--binary",
        bin("aitm"),
        "--extension-id",
        id,
        "--register",
      ).trim();
      registered = true;
      fs.mkdirSync(path.join(profile, "NativeMessagingHosts"), {
        recursive: true,
      });
      fs.copyFileSync(
        configured,
        path.join(profile, "NativeMessagingHosts/org.aitm.bridge.json"),
      );
    }
    ctx = await chromium.launchPersistentContext(profile, {
      executablePath: process.env.CHROME_BIN || chromium.executablePath(),
      headless: process.env.AITM_CHROME_HEADFUL !== "1",
      ignoreDefaultArgs: ["--disable-extensions"],
      args: ["--enable-unsafe-extension-debugging"],
      env: win ? windowsEnv : { ...env, HOME: dir },
    });
    const control = await ctx.browser().newBrowserCDPSession();
    const loaded = await control.send("Extensions.loadUnpacked", {
      path: extension,
    });
    if (win) {
      assert.match(loaded.id, /^[a-p]{32}$/);
      assert.deepEqual(snapshot().sessions, []);
      registered = true;
      const registryPath = windows("Register", "-ExtensionId", loaded.id);
      assert.equal(registryPath, manifestPath);
      const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
      assert.equal(manifest.name, "org.aitm.bridge");
      assert.equal(manifest.type, "stdio");
      assert.deepEqual(manifest.allowed_origins, [`chrome-extension://${loaded.id}/`]);
      assert.equal(manifest.path, fs.realpathSync.native(bin("aitm")));
      console.log("Invoked Register now in the packaged desktop without Python. Verified HKCU, the matching extension origin, and the adjacent aitm.exe.");
      console.log(windows("Preview"));
      assert.doesNotThrow(() => process.kill(daemon.pid, 0), "The regular collector must keep running after preview cleanup");
      assert.deepEqual(snapshot().sessions, [], "The preview must leave the regular collector and its sessions intact");
    } else {
      assert.equal(loaded.id, id);
    }
    const worker = async () =>
      ctx.serviceWorkers()[0] ||
      (await ctx.waitForEvent("serviceworker", { timeout: 15000 }));
    const refresh = async (url) =>
      (await worker()).evaluate(async (url) => {
        const [tab] = await chrome.tabs.query({ url });
        return chrome.tabs.sendMessage(tab.id, { type: "aitm.refresh" });
      }, url);
    const chatURL = "https://chatgpt.com/c/test-chat";
    // Keep Chromium alive while the last observed conversation is closed.
    if (!ctx.pages().length) await ctx.newPage();
    let chatBody = chatTurn(1, true);
    await ctx.route(chatURL, (r) =>
      r.fulfill({ contentType: "text/html; charset=UTF-8", body: conversationHtml(chatBody) }),
    );
    const page = await ctx.newPage();
    await page.goto(chatURL);
    await eventually(
      "initial history",
      () => read("test-chat")?.results["answer-1"] === true,
    );
    const source = read("test-chat").source;
    await eventually("read-only Doctor identified the matching profile and tab", () => {
      const output = cli("doctor", "--source", source, "--session", "test-chat", "--json");
      const findings = JSON.parse(output).checks.map(c => c.finding);
      assert(!output.includes("test-chat") && !output.includes(conversationTitle));
      return findings.includes("bridge") && findings.includes("matching_tab");
    });
    assert.equal(read("test-chat").discovered_name, conversationTitle);
    if (win) {
      assert.deepEqual(snapshot().sessions.map((session) => session.id), ["test-chat"]);
      windows("Session", "-SessionTitle", conversationTitle);
      console.log(`The packaged extension delivered the first synthetic ChatGPT session through native messaging in Chrome ${ctx.browser().version()}, and the packaged desktop showed it in Explorer.`);
    }
    const addTurn = (html) =>
      page.evaluate(
        (html) => document.body.insertAdjacentHTML("beforeend", html),
        html,
      );
    const finishTurn = (html) =>
      page.evaluate(
        (html) => (document.body.lastElementChild.outerHTML = html),
        html,
      );
    const other = await ctx.newPage();
    await other.bringToFront();
    const tabId = async (url) =>
      (await worker()).evaluate(
        async (url) => (await chrome.tabs.query({ url }))[0]?.id,
        url,
      );
    const observedTab = await tabId(chatURL);
    const tabCount = ctx.pages().length;
    const activeTab = async (requireFocusedWindow = false) =>
      (await worker()).evaluate(async (requireFocusedWindow) => {
        const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
        if (!tab || (requireFocusedWindow && !(await chrome.windows.get(tab.windowId)).focused))
          return undefined;
        return tab.id;
      }, requireFocusedWindow);
    // Optional macOS leg: drive the real panel against this same isolated browser
    // and collector. The existing Chrome assertions verify the GUI's effect.
    const desktopAction = (action, ...options) => {
      const raw = execFileSync(
        process.env.ORCA_CLI_COMMAND || "orca",
        [
          "computer",
          action,
          "--app",
          "pid:" + desktop.pid,
          ...options,
          "--json",
        ],
        { encoding: "utf8", timeout: 20000 },
      );
      const reply = JSON.parse(raw);
      assert.ok(reply.ok, JSON.stringify(reply.error));
      return reply.result;
    };
    const pressButton = (label) => {
      desktopAction("wait", "--text", "button " + label);
      const { treeText } = desktopAction(
        "get-app-state",
        "--no-screenshot",
      ).snapshot;
      const line = treeText
        .split("\n")
        .find((row) => row.includes(" button " + label));
      assert.ok(line, label);
      desktopAction(
        "click",
        "--element-index",
        line.trim().split(" ")[0],
        "--no-screenshot",
      );
    };
    if (!win && process.env.AITM_DESKTOP_E2E === "1") {
      fs.writeFileSync(path.join(env.AITM_HOME, "onboarding"), "done\n");
      desktop = spawn(
        path.join(root, "target/debug", filename("aitm-desktop")),
        [],
        { env, stdio: "ignore" },
      );
      pressButton(conversationTitle);
      desktopAction("wait", "--text", "실행 타임라인");
      assert.notEqual(await activeTab(), observedTab);
      pressButton("크롬 탭으로 이동");
      try {
        await eventually("docked detail focused the observed Chrome tab", async () =>
          (await activeTab(true)) === observedTab,
        );
      } catch (error) {
        console.error(desktopAction("get-app-state", "--no-screenshot").snapshot.treeText);
        throw error;
      }
      await other.bringToFront();
      pressButton("상세 확장");
      pressButton("메시지");
      desktopAction("wait", "--text", "TEST-USER-PROMPT-1");
      const detail = desktopAction("get-app-state", "--no-screenshot").snapshot.treeText;
      assert.ok(!detail.includes("TEST-ASSISTANT-REPLY") && !detail.includes("TEST-EDIT-CONTROL"));
      assert.notEqual(await activeTab(), observedTab);
      pressButton("크롬 탭으로 이동");
      await eventually("expanded detail focused the observed Chrome tab", async () =>
        (await activeTab(true)) === observedTab,
      );
    } else {
      cli("focus", source, "test-chat");
    }
    assert.equal(await activeTab(), observedTab);
    assert.equal(ctx.pages().length, tabCount);
    const duplicate = await ctx.newPage();
    await duplicate.goto(chatURL);
    await duplicate.bringToFront();
    const duplicateTab = await (await worker()).evaluate(
      async (url) => (await chrome.tabs.query({ url, active: true }))[0]?.id,
      chatURL,
    );
    assert.notEqual(duplicateTab, observedTab);
    const observer = (tab) => Object.keys(read("test-chat").observed)
      .find((id) => id.endsWith("-" + tab));
    await eventually("duplicate ChatGPT tab observed", () => !!observer(duplicateTab));
    const originalObserver = observer(observedTab);
    const duplicateObserver = observer(duplicateTab);
    await (await worker()).evaluate(
      (tab) => chrome.tabs.sendMessage(tab, { type: "aitm.refresh" }),
      observedTab,
    );
    await eventually("original tab is the latest observation", () => {
      const { observed } = read("test-chat");
      return observed[originalObserver] > observed[duplicateObserver];
    });
    cli("focus", source, "test-chat");
    assert.equal(await (await worker()).evaluate(
      async () => (await chrome.tabs.query({ active: true, lastFocusedWindow: true }))[0]?.id,
    ), observedTab);
    await duplicate.close();
    await other.close();
    await addTurn(chatTurn(2, true));
    await eventually(
      "fast new result",
      () => read("test-chat").results["answer-2"] === false,
    );
    if (desktop) {
      desktopAction("wait", "--text", "TEST-USER-PROMPT-2");
      assert.ok(!desktopAction("get-app-state", "--no-screenshot").snapshot.treeText.includes("TEST-USER-PROMPT-1"));
      pressButton("결과 확인함");
      await eventually(
        "panel acknowledged new browser result",
        () => read("test-chat").results["answer-2"] === true,
      );
      desktop.kill();
      await new Promise((resolve) => desktop.once("exit", resolve));
      desktop = undefined;
    } else {
      cli("ack", source, "test-chat", "answer-2");
    }
    const baseline = read("test-chat");
    await refresh(chatURL);
    await eventually(
      "heartbeat after ack",
      () => read("test-chat").last > baseline.last,
    );
    assert.equal(read("test-chat").progress, baseline.progress);
    assert.equal(read("test-chat").marks.length, baseline.marks.length);
    assert.equal(read("test-chat").results["answer-2"], true);
    assert.ok(!JSON.stringify(snapshot()).includes("TEST-USER-PROMPT"));
    assert.ok(await (await worker()).evaluate(async () =>
      !JSON.stringify(await chrome.storage.local.get(null)).includes("TEST-USER-PROMPT"),
    ));
    for (const name of ["events.sqlite3", "events.sqlite3-wal"]) {
      const file = path.join(env.AITM_HOME, name);
      if (fs.existsSync(file)) assert.ok(!fs.readFileSync(file).includes("TEST-USER-PROMPT"));
    }

    await addTurn(chatTurn(3, false));
    await eventually(
      "in-flight turn",
      () => read("test-chat").runs["user-3"]?.phase === "Generating",
    );
    cli("unobserve", source);
    await finishTurn(chatTurn(3, true));
    // Wait until the extension's durable queue has delivered the paused update.
    await eventually("delivery while paused", async () =>
      (await worker()).evaluate(async () => {
        const data = await chrome.storage.local.get(null);
        return (
          data.queue?.length === 0 &&
          Object.entries(data).some(
            ([key, e]) =>
              key.startsWith("tab") && e.payload?.result_id === "answer-3",
          )
        );
      }),
    );
    assert.equal(read("test-chat").results["answer-3"], undefined);
    const paused = JSON.parse(cli("doctor", "--source", source, "--json"));
    assert(!paused.actions.includes("fix"));
    assert.equal(paused.summary.paused_sessions, 1);
    cli("observe", source);
    await refresh(chatURL);
    await eventually(
      "reconciled pause",
      () => read("test-chat").runs["user-3"].phase === "Completed",
    );
    assert.equal(read("test-chat").results["answer-3"], false);
    assert(read("test-chat").marks.some((m) => m.phase === "Gap"));

    // The current ChatGPT view exposes the turn state without a stop-button test ID.
    await addTurn(`<div data-talvt-turn-state="in_progress">
      <div data-chatgpt-search-unit-key="a:0:user" data-chatgpt-search-message-ids="user-4"></div>
      <div data-chatgpt-search-unit-key="a:2:assistant" data-chatgpt-search-message-ids="answer-4"></div>
      <button aria-label="중지"></button>
    </div>`);
    await eventually(
      "ChatGPT in-progress turn without a stop-button test ID",
      () => read("test-chat").runs["user-4"]?.phase === "Generating",
    );
    // Drive the Page Lifecycle event handlers inside this isolated fixture.
    await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
    await eventually(
      "suspended observer",
      () => !Object.values(read("test-chat").observers).includes(true),
    );
    assert.equal(read("test-chat").runs["user-4"].phase, "Generating");
    await page.evaluate(() => document.dispatchEvent(new Event("resume")));
    await eventually("resumed observer", () =>
      Object.values(read("test-chat").observers).includes(true),
    );
    // Remote browser snapshot resync recovers a suspended tab without manual resume.
    await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
    await eventually(
      "suspended observer before remote refresh",
      () => !Object.values(read("test-chat").observers).includes(true),
    );
    // A matching tab can ACK while delivering no snapshot. Keep the real
    // native messaging round-trip and suppress only this fixture's refresh.
    const repairArgs = ["doctor", "--source", source, "--session", "test-chat", "--fix", "--json"];
    await (await worker()).evaluate(() => {
      self.savedSendMessage = chrome.tabs.sendMessage.bind(chrome.tabs);
      chrome.tabs.sendMessage = (id, message, ...args) => message.type === "aitm.refresh"
        ? Promise.resolve({ observing: true })
        : self.savedSendMessage(id, message, ...args);
    });
    const noSignal = spawnSync(bin("aitm"), repairArgs, { env, encoding: "utf8", timeout: 15000 });
    assert.equal(noSignal.status, 2, noSignal.stderr);
    assert.equal(JSON.parse(noSignal.stdout).repair, "no_change");
    const batch = spawnSync(bin("aitm"), ["doctor", "--fix", "--json"], {
      env, encoding: "utf8", timeout: 15000,
    });
    assert.equal(batch.status, 2, batch.stderr);
    const unverified = JSON.parse(batch.stdout);
    assert.equal(unverified.repair, "no_change");
    assert.equal(unverified.repair_summary.unchanged, 1);
    assert.equal(unverified.repair_summary.fixed, 0);
    assert(!batch.stdout.includes("test-chat") && !batch.stdout.includes(conversationTitle));
    assert.equal(read("test-chat").runs["user-4"].phase, "Generating");
    assert(!Object.values(read("test-chat").observers).includes(true));
    await (await worker()).evaluate(() => {
      chrome.tabs.sendMessage = self.savedSendMessage;
      delete self.savedSendMessage;
    });
    assert.equal(JSON.parse(cli(...repairArgs)).repair, "new_signal");
    await eventually("remote refresh resumed observer", () =>
      Object.values(read("test-chat").observers).includes(true),
    );
    await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
    await eventually("suspended observer before source repair", () =>
      !Object.values(read("test-chat").observers).includes(true),
    );
    const scoped = JSON.parse(cli("doctor", "--source", source, "--fix", "--json"));
    assert.equal(scoped.repair, "new_signal");
    assert.equal(scoped.repair_summary.fixed, 1);
    assert.equal(scoped.repair_summary.remaining_issues, 0);
    assert(Object.values(read("test-chat").observers).includes(true));

    const extensionPage = await ctx.newPage();
    await extensionPage.goto("chrome://extensions/");
    const tabKey = "tab" + observedTab;
    const epoch = async () =>
      (await worker()).evaluate(
        async (key) => (await chrome.storage.local.get(key))[key]?.epoch,
        tabKey,
      );
    const firstEpoch = await epoch();
    await extensionPage.evaluate(async (id) => {
      // The CDP load bypasses the profile's Developer mode setting; a user
      // reloading an unpacked extension in chrome://extensions already has it on.
      await chrome.developerPrivate.updateProfileConfiguration({ inDeveloperMode: true });
      await chrome.developerPrivate.reload(id, { failQuietly: false });
    }, loaded.id);
    await eventually(
      "extension reattached to an existing tab",
      async () => {
        try {
          return (
            (await epoch()) > firstEpoch &&
            Object.values(read("test-chat").observers).includes(true)
          );
        } catch {
          return false;
        }
      },
      30000,
    );
    await extensionPage.close();
    await stopDaemon();
    await finishTurn(chatTurn(4, true));
    await eventually("durable pending result", async () =>
      (await worker()).evaluate(async () => {
        const { queue } = await chrome.storage.local.get("queue");
        return queue?.some((e) => e.payload?.result_id === "answer-4");
      }),
    );
    await startDaemon();
    await refresh(chatURL);
    await eventually(
      "delivery after restart",
      () => read("test-chat").results["answer-4"] === false,
    );
    assert.equal(read("test-chat").results["answer-2"], true);

    chatBody = chatTurn(4, true);
    const second = await ctx.newPage();
    await second.goto(chatURL);
    const observers = () =>
      Object.values(read("test-chat").observers).filter(Boolean).length;
    await eventually("second tab", () => observers() === 2);
    await page.close();
    await eventually("one observer remains", () => observers() === 1);
    await second.close();
    await eventually("last tab closed", () => observers() === 0);
    // Reopen a closed conversation tab for a verified registered site via the extension.
    const anchorURL = "https://chatgpt.com/c/anchor-chat";
    await ctx.route(anchorURL, (r) =>
      r.fulfill({ contentType: "text/html; charset=UTF-8", body: conversationHtml(chatTurn(1, true)) }),
    );
    const anchor = await ctx.newPage();
    await anchor.goto(anchorURL);
    await eventually("anchor tab connected", () =>
      Object.values(read("anchor-chat")?.observers || {}).includes(true),
    );
    cli("reopen-browser", source, "test-chat");
    await eventually("reopened closed ChatGPT tab", () => observers() === 1);
    for (const p of ctx.pages()) {
      if (p.url() === chatURL || p.url() === anchorURL) await p.close();
    }
    await eventually("reopened tabs closed", () => observers() === 0);
    assert.deepEqual(Object.keys(read("test-chat").results).sort(), [
      "answer-1",
      "answer-2",
      "answer-3",
      "answer-4",
    ]);

    const fixtures = [
      [
        "https://gemini.google.com/u/1/app/test-gemini",
        '<model-response id="model"></model-response>',
        'data-test-id="stop-button"',
        'data-test-id="copy-button"',
      ],
      [
        "https://claude.ai/chat/test-claude",
        '<div id="model" class="font-claude-response"></div>',
        'aria-label="Stop response"',
        'data-testid="action-bar-copy"',
      ],
      [
        "https://grok.com/c/test-grok",
        '<div id="model" data-testid="assistant-message"></div>',
        'aria-label="Stop generating"',
        'aria-label="Copy response"',
      ],
    ];
    for (const [url, reply, stop, copy] of fixtures) {
      const sid = url.split("/").at(-1);
      const tab = await ctx.newPage();
      await tab.route(url, (r) =>
        r.fulfill({
          contentType: "text/html",
          body: reply + `<button id="stop" ${stop}></button>`,
        }),
      );
      await tab.goto(url);
      await eventually(
        sid + " generating",
        () => read(sid)?.runs.model?.phase === "Generating",
      );
      await tab.evaluate((copy) => {
        document.querySelector("#stop").remove();
        document.querySelector("#model").innerHTML =
          `<button ${copy}></button>`;
      }, copy);
      await eventually(
        sid + " ready",
        () => read(sid)?.results.model === false,
      );
      await tab.close();
      await eventually(
        sid + " disconnected",
        () => !Object.values(read(sid).observers).includes(true),
      );
    }
    assert.throws(() => cli("focus", source, "test-chat"));
    console.log(
      "Passed: native Chrome delivery on four DOM fixtures, exact focus with a duplicate tab open, fast completion, freeze/resume, extension reload, durable replay, acknowledgements and tab teardown",
    );
    if (win) {
      const manifest = fs.readFileSync(manifestPath, "utf8");
      assert.deepEqual(await probeNativeHost(await worker()), { answered: true });
      try {
        const legacyManifest = JSON.parse(manifest);
        legacyManifest.path = path.toNamespacedPath(legacyManifest.path);
        fs.writeFileSync(manifestPath, JSON.stringify(legacyManifest));
        console.log("Legacy Windows executable path control:", await probeNativeHost(await worker()));
      } finally {
        fs.writeFileSync(manifestPath, manifest);
      }
      await ctx.close();
      ctx = undefined;
      console.log(windows("Unregister", "-ExtensionId", loaded.id));
    }
  } catch (error) {
    failed = true;
    const sw = ctx?.serviceWorkers()[0];
    if (sw)
      console.error(
        "Browser delivery state",
        await sw
          .evaluate(async () => {
            const { queue } = await chrome.storage.local.get("queue");
            return { id: chrome.runtime.id, queue: queue?.map((e) => e.kind) };
          })
          .catch((e) => e.message),
      );
    if (win && sw && registered)
      console.error("Chrome native messaging probe:", await probeNativeHost(sw).catch((e) => e.message));
    if (daemon?.exitCode === null)
      console.error(
        "Test sessions",
        snapshot().sessions.map((s) => ({
          id: s.id,
          phase: s.runs,
          results: s.results,
        })),
      );
    throw error;
  } finally {
    try {
      desktop?.kill();
      if (ctx) await ctx.close();
    } finally {
      try {
        if (registered) {
          if (win) {
            windows("Cleanup");
            console.log("Verified cleanup of the isolated HKCU registration slot.");
          } else {
            configure("--unregister");
          }
        }
      } catch (cleanupError) {
        if (!failed) throw cleanupError;
        console.error("Native host cleanup also failed:", cleanupError);
      } finally {
        await stopDaemon();
        fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
      }
    }
  }
}
test().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
