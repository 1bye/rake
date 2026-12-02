// Requires Node 22+, Chrome, Rust's Web target and matching wasm-bindgen-cli.
import assert from 'node:assert/strict';
import {spawn, spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {createBrowserCdp} from './browser-test-cdp.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const temporary = await mkdtemp(join(tmpdir(), 'rake-web-locale-'));
const chrome = process.env.CHROME_BIN ?? (process.platform === 'darwin' ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome' : 'google-chrome');
const bootstrap = `<!doctype html>
<script type="module">
  import * as fixture from '/fixture.js';
  window.fixture = fixture;
  window.languages = ['fr-FR', 'pt-BR', 'en-GB'];
  window.languageReads = 0;
  Object.defineProperty(navigator, 'languages', {
    get() { window.languageReads++; return window.languages; },
  });
  window.languageListeners = new Set();
  const {addEventListener, removeEventListener} = window;
  window.addEventListener = function(type, listener, ...options) {
    if (type === 'languagechange') languageListeners.add(listener);
    return addEventListener.call(this, type, listener, ...options);
  };
  window.removeEventListener = function(type, listener, ...options) {
    if (type === 'languagechange') languageListeners.delete(listener);
    return removeEventListener.call(this, type, listener, ...options);
  };
  window.changeLanguages = languages => {
    window.languages = languages;
    dispatchEvent(new Event('languagechange'));
  };
  try { await fixture.default(); fixture.start(); }
  catch (error) { window.startError = String(error); }
</script>`;

let chromeProcess, server, cdp;
let stderr = '';
async function eventually(check, description) {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const result = await check();
    if (result) return result;
    if (chromeProcess.exitCode !== null) break;
    await delay(30);
  }
  throw new Error(`Timed out waiting for ${description}\n${stderr}`);
}

try {
  const env = {...process.env, CARGO_PROFILE_DEV_DEBUG: '0', CARGO_INCREMENTAL: '0'};
  const built = spawnSync('cargo', ['build', '-p', 'rake-app', '--example', 'web-locale', '--features', 'locale', '--target', 'wasm32-unknown-unknown', '--locked'], {cwd: root, env, stdio: 'inherit'});
  assert.equal(built.status, 0, 'build the locale window fixture');
  const target = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target');
  const generated = spawnSync(process.env.WASM_BINDGEN ?? 'wasm-bindgen', ['--target', 'web', '--out-name', 'fixture', '--out-dir', temporary, join(target, 'wasm32-unknown-unknown/debug/examples/web_locale.wasm')], {stdio: 'inherit'});
  assert.equal(generated.status, 0, 'generate bindings with the matching wasm-bindgen CLI');

  server = createServer(async (request, response) => {
    const path = new URL(request.url, 'http://localhost').pathname;
    try {
      if (path === '/') {
        response.writeHead(200, {'Content-Type': 'text/html'}).end(bootstrap);
        return;
      }
      const data = await readFile(join(temporary, path));
      response.writeHead(200, {'Content-Type': path.endsWith('.wasm') ? 'application/wasm' : 'text/javascript'}).end(data);
    } catch {
      response.writeHead(404).end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const profile = join(temporary, 'profile');
  chromeProcess = spawn(chrome, ['--headless=new', '--enable-unsafe-webgpu', '--no-first-run', '--disable-background-networking', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'], {stdio: ['ignore', 'ignore', 'pipe']});
  chromeProcess.stderr.on('data', data => { stderr = (stderr + data).slice(-8000); });
  const port = await eventually(async () => {
    try { return (await readFile(join(profile, 'DevToolsActivePort'), 'utf8')).split('\n')[0]; }
    catch { return null; }
  }, 'Chrome debugging port');
  const browser = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
  const socket = new WebSocket(browser.webSocketDebuggerUrl);
  await once(socket, 'open');
  cdp = createBrowserCdp(socket, chromeProcess, {stderr: () => stderr});
  const {targetId} = await cdp.call('Target.createTarget', {url: 'about:blank'});
  const {sessionId} = await cdp.call('Target.attachToTarget', {targetId, flatten: true});
  await cdp.call('Page.navigate', {url: `http://127.0.0.1:${server.address().port}/`}, sessionId);
  async function evaluate(expression) {
    const reply = await cdp.call('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true}, sessionId);
    assert(!reply.exceptionDetails, JSON.stringify(reply.exceptionDetails));
    return reply.result.value;
  }
  const expectRender = message => eventually(async () => {
    const [rendered, error] = await evaluate('[window.renderedLocaleMessage, window.startError]');
    assert.equal(error, null, 'fixture startup');
    return rendered === message;
  }, `custom window to render ${message}`);
  const afterFrames = 'new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))';

  await expectRender('Olá');
  assert.equal(await evaluate('languageListeners.size'), 1);
  await evaluate('changeLanguages(["en-GB", "pt-PT"])');
  await expectRender('Hello');
  await evaluate('fixture.select_english(true)');
  const explicitReads = await evaluate('languageReads');
  await evaluate(`changeLanguages(["pt-PT"]); ${afterFrames}`);
  assert.equal(await evaluate('languageReads'), explicitReads, 'explicit mode skips re-detection');
  assert.equal(await evaluate('renderedLocaleMessage'), 'Hello');
  await evaluate('fixture.select_english(false)');
  await expectRender('Olá');

  const beforeReinstall = await evaluate('languageReads');
  await evaluate(`changeLanguages(["pt-PT"]); fixture.reinstall(); fixture.reinstall(); ${afterFrames}`);
  assert.equal(await evaluate('languageListeners.size'), 1);
  const systemReads = await evaluate('languageReads');
  assert.equal(systemReads, beforeReinstall + 2, 'reinstall cancels queued re-detection from the old listener');
  await evaluate('changeLanguages(["ja-JP"])');
  await expectRender('Hello');
  assert.equal(await evaluate('languageReads'), systemReads + 1, 'reinstall leaves a single active listener');

  await evaluate(`changeLanguages(["pt-PT"]); fixture.shutdown(); changeLanguages(["pt-PT"]); ${afterFrames}`);
  assert.equal(await evaluate('languageListeners.size'), 0);
  assert.equal(await evaluate('languageReads'), systemReads + 1, 'shutdown cancels queued re-detection');
  console.log('PASS: browser locale negotiation, custom window refresh, explicit mode, reinstall and shutdown');
} finally {
  cdp?.close();
  if (chromeProcess && chromeProcess.exitCode === null && chromeProcess.signalCode === null) {
    chromeProcess.kill();
    await once(chromeProcess, 'exit');
  }
  server?.close();
  await rm(temporary, {recursive: true, force: true});
}
