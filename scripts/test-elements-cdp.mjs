// Covers: native view! text, styles and accessibility through CDP, and localized inspection through CDP and ctl.
// Real: GPUI window/GPU, private Unix control, CLI, TCP and WebSocket. Doubles: none.
// Requires: macOS GUI, Node 22+, cargo build -p rake-app-cli -p rake-view --features rake/devtools.
// For localized inspection, build with rake-view/i18n-icu,rake-view/devtools and pass --locale.
// This verifies live protocol behavior; it does not automate Chrome's UI.
import assert from 'node:assert/strict';
import {spawn, execFileSync} from 'node:child_process';
import {mkdtempSync, mkdirSync, openSync, closeSync, rmSync, readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {setTimeout as delay} from 'node:timers/promises';
import {RakeAgent} from '../crates/rake-cli/scripts/rake-agent.mjs';

assert.equal(process.platform, 'darwin', 'requires a real macOS GUI; never silently skip');
const root = fileURLToPath(new URL('../', import.meta.url));
const serve = process.argv.includes('--serve');
const locale = process.argv.includes('--locale');
assert.ok(!(serve && locale), 'run --locale without --serve');
const directory = mkdtempSync('/tmp/rake-elements-cdp-'), control = join(directory, 'control');
mkdirSync(control, {mode:0o700});
const env = {...process.env, RAKE_DEV_CONTROL:'1', RAKE_CONTROL_DIR:control,
  ...(locale ? {RAKE_DEV_PREVIEW:'1', RAKE_VIEW_LOCALE:'en'} : {})};
const cli = join(root, 'target/debug/rake'), logPath = join(directory, 'runtime.log');
const log = openSync(logPath, 'w', 0o600), children = [];
let socket, intentionalClose = false;
const pending = new Map(), events = [];
let next = 0;
async function eventually(check) {
  const deadline = Date.now() + 20000; let last;
  while (Date.now() < deadline) {
    try { const result = await check(); if (result) return result; } catch (error) { last = error; }
    await delay(50);
  }
  throw new Error('Live Elements check timed out', {cause:last});
}
function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = ++next, timer = setTimeout(() => { pending.delete(id); reject(new Error(method + ' timed out')); }, 5000);
    pending.set(id, {resolve, reject, timer, method}); socket.send(JSON.stringify({id, method, params}));
  });
}
async function evaluate(expression) {
  const result = await call('Runtime.evaluate',{expression});
  assert.ok(!result.exceptionDetails, JSON.stringify(result.exceptionDetails));
  return result;
}
function flatten(node) { return [node, ...(node.children || []).flatMap(flatten)]; }
function semantic(node, id) { return node.attributes?.some((value, i, values) => i % 2 === 0 && value === 'id' && values[i+1] === id); }

function ctlInspect(...args) {
  const reply = JSON.parse(execFileSync(cli, ['ctl','--session',directory,'--json','inspect',...args],
    {env, timeout:4000, stdio:['ignore','pipe','pipe']}));
  assert.equal(reply.type, 'elements');
  return reply.value;
}

async function verifyLocale(client) {
  const window = client.windowId;
  const key = 'inbox-add';
  const query = {messageKey:key};
  const buttonQuery = {...query, role:'Button'};
  const findElements = (query, options = {}) => client.call('Rake.findElements', {query, ...options});
  const ctlByKey = (...args) => ctlInspect('message-key',key,...args);
  const windowScope = id => ['--window',`window-${id}`];

  async function inspectAdd(tag, name) {
    const button = await eventually(async () => {
      const reply = await findElements(buttonQuery);
      assert.equal(reply.locale, tag);
      assert.equal(reply.elements[0]?.name, name);
      return reply;
    });
    assert.equal(button.totalMatches, 1);
    const [control] = button.elements;
    assert.equal(control.id, key);
    assert.equal(control.messageKey, key);
    const all = await findElements(query);
    assert.equal(all.totalMatches, 2);
    const label = all.elements.find(element => element.parentId === control.nodeId);
    assert.equal(label?.messageKey, key);
    assert.equal(label.text, name);
    assert.equal((await findElements(query, {rootNodeId:label.nodeId})).totalMatches, 1);
    assert.equal((await findElements(buttonQuery, {rootNodeId:label.nodeId})).totalMatches, 0);
    await assert.rejects(client.call('Rake.getActionability', {query}),
      error => error.category === 'ambiguous_element');
    assert.equal((await findElements({messageKey:key.toUpperCase()})).totalMatches, 0);
    const ax = await client.call('Accessibility.getFullAXTree');
    const accessible = ax.nodes.find(node => node.backendDOMNodeId === control.nodeId);
    assert.equal(accessible?.messageKey, key);
    assert.equal(accessible.name.value, name);

    const ctlAll = ctlByKey(...windowScope(client.windowId));
    assert.equal(ctlAll.elements.length, 2);
    assert.ok(ctlAll.elements.every(element => element.accessibility.messageKey === key));
    assert.equal(ctlAll.elements.find(element => element.semantic_id === key)?.accessibility.name, name);
    assert.ok(ctlAll.elements.some(element => element.text === name));
    const ctlButton = ctlByKey('--role','button',...windowScope(client.windowId));
    assert.equal(ctlButton.locale, tag);
    assert.equal(ctlButton.elements.length, 1);
    assert.equal(ctlButton.elements[0].semantic_id, key);
    assert.equal(ctlButton.elements[0].accessibility.name, name);
    return {cdp:button.revision, ctl:ctlButton.capture, stableId:control.stableId};
  }

  const english = await inspectAdd('en','Add a message');
  assert.ok(english.stableId);
  assert.equal(ctlByKey().elements.length, 2);
  assert.equal(ctlInspect('message-key',key.toUpperCase()).elements.length, 0);
  await client.click(await client.find({id:'inbox-portuguese'}));
  const portuguese = await inspectAdd('pt-PT','Adicionar uma mensagem');
  assert.notEqual(portuguese.cdp.capture, english.cdp.capture);
  assert.notEqual(portuguese.ctl, english.ctl);
  assert.equal(portuguese.stableId, english.stableId);
  await assert.rejects(findElements(query, {expectedRevision:english.cdp}),
    error => error.category === 'snapshot_changed');

  await client.click(await client.find({id:'inbox-new-window'}));
  const second = await eventually(async () => (await client.windows()).find(entry => entry.window !== window));
  await client.selectWindow(second.window);
  const secondPortuguese = await inspectAdd('pt-PT','Adicionar uma mensagem');
  await client.click(await client.find({id:'inbox-english'}));
  const secondEnglish = await inspectAdd('en','Add a message');
  assert.notEqual(secondEnglish.cdp.capture, secondPortuguese.cdp.capture);
  assert.notEqual(secondEnglish.ctl, secondPortuguese.ctl);
  assert.equal(secondEnglish.stableId, secondPortuguese.stableId);
  await client.click(await client.find({id:'inbox-counter'}));
  const showInputs = await eventually(async () => client.find({id:'try-inputs'}));
  await client.click(showInputs);
  const fields = [
    {id:'base-message',name:'Message',value:'private-message-104',
      summary:value => `Message characters: ${value.length}`},
    {id:'base-password',name:'Password',value:'private-password-104',
      summary:() => 'Password entered'},
    {id:'base-notes',name:'Notes',value:'private-notes-104',
      summary:value => `Note characters: ${value.length} across 1 lines`},
  ];
  for (const {id, name, summary, value} of fields) {
    const field = await eventually(async () => client.find({id}));
    assert.equal(field.name, name);
    await client.click(field);
    await client.typeText(value);
    await client.waitFor({text:summary(value)});
    const result = await client.find({id});
    assert.equal(result.textContent, '');
    assert.equal(result.messageKey, null);
    assert.equal((await findElements({messageKey:value})).totalMatches, 0);
    assert.equal(ctlInspect('message-key',value,...windowScope(second.window)).elements.length, 0);
  }
  assert.equal((await findElements(query)).totalMatches, 0);
  assert.equal(ctlByKey(...windowScope(second.window)).elements.length, 0);
  assert.equal(ctlByKey('--role','Button',...windowScope(window)).elements.length, 1);
  const surfaces = {
    semantic: await client.snapshot({}, {limit:256}),
    DOM: await client.call('DOM.getDocument',{depth:-1}),
    AX: await client.call('Accessibility.getFullAXTree'),
    ctl: ctlInspect('tree'),
  };
  assert.equal(surfaces.semantic.hasMore, false);
  for (const {id, value} of fields) {
    assert.ok(surfaces.ctl.elements.some(element => element.semantic_id === id),
      `ctl tree is missing ${id}`);
    for (const [surface, reply] of Object.entries(surfaces)) {
      assert.ok(!JSON.stringify(reply).includes(value), `${surface} exposed the ${id} value`);
    }
  }
  await client.selectWindow(window);
  assert.equal((await findElements(query)).totalMatches, 2);
  console.log('Localized inspection passed duplicate keys, scoping, translated labels, capture revisions and input privacy through CDP and ctl.');
}

let agent;
try {
  children.push(spawn(join(root, 'target/debug/rake-view'), [], {cwd:root, env, stdio:['ignore', log, log]}));
  const capture = await eventually(() => {
    const tree = ctlInspect('tree');
    return tree.elements.some(node => node.semantic_id === (locale ? 'inbox-add' : 'increment')) && tree;
  });
  const adapter = spawn(cli, ['cdp','--session',directory,'--no-open','--json'], {cwd:root, env, stdio:['ignore','pipe',log]}); children.push(adapter);
  const discovery = await new Promise((resolve, reject) => {
    const lines = createInterface({input:adapter.stdout}), timer = setTimeout(() => reject(new Error('CDP discovery timed out')), 5000);
    lines.on('line', line => { try { const value = JSON.parse(line); if (value.event === 'cdp_listening') { clearTimeout(timer); resolve(value.url); } } catch {} });
    adapter.once('error', reject);
  });
  if (locale) {
    agent = await RakeAgent.connect(discovery);
    await verifyLocale(agent);
  } else {
    await verifyElements(discovery, capture);
  }
} catch (error) {
  console.error(readFileSync(logPath,'utf8')); throw error;
} finally {
  agent?.close();
  intentionalClose = true; socket?.close();
  for (const request of pending.values()) clearTimeout(request.timer);
  for (const child of children.reverse()) {
    if (child.exitCode !== null || child.signalCode !== null) continue;
    const ended = new Promise(resolve=>child.once('exit',resolve)); child.kill('SIGTERM');
    await Promise.race([ended,delay(3000)]); if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await ended; }
  }
  closeSync(log); rmSync(directory,{recursive:true,force:true});
}

async function verifyElements(discovery, capture) {
  const target = await eventually(async () => (await (await fetch(discovery + '/json/list')).json())[0]);
  socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { socket.addEventListener('open',resolve,{once:true}); socket.addEventListener('error',reject,{once:true}); });
  socket.addEventListener('error', () => { if (!intentionalClose) for (const request of pending.values()) request.reject(new Error('WebSocket failed')); });
  socket.addEventListener('message', event => {
    const reply = JSON.parse(event.data), request = pending.get(reply.id);
    if (request) { pending.delete(reply.id); clearTimeout(request.timer); reply.error ? request.reject(new Error(`${request.method}: ${JSON.stringify(reply.error)}`)) : request.resolve(reply.result); }
    else if (reply.method && events.length < 256) events.push(reply);
  });
  await call('DOM.enable'); await call('CSS.enable'); await call('Accessibility.enable');
  if (serve) {
    console.log(JSON.stringify({session:directory,devtoolsFrontendUrl:target.devtoolsFrontendUrl}));
    await new Promise(resolve => { process.once('SIGINT',resolve); process.once('SIGTERM',resolve); });
  } else {
  const document = await call('DOM.getDocument', {depth:-1}), nodes = flatten(document.root);
  const paragraph = nodes.find(node => node.nodeName === 'p' && node.children?.some(child => child.nodeValue === 'Count: 0'));
  assert.ok(paragraph, 'paragraph text must reach CDP');
  const preview = (await call('DOM.describeNode',{nodeId:paragraph.nodeId,depth:0})).node;
  assert.equal(preview.children[0].nodeType, 3, 'lazy preview includes native text node');
  assert.equal((await call('DOM.getOuterHTML',{nodeId:paragraph.nodeId})).outerHTML, '<p>Count: 0</p>');
  const textNode = preview.children[0], temporary = '<Temporary> café 你好 🙂 '.repeat(12);
  const renderedText = async () => (await call('DOM.describeNode',{nodeId:textNode.nodeId})).node.nodeValue;
  const measuredHeight = async () => parseFloat((await call('CSS.getComputedStyleForNode',{nodeId:paragraph.nodeId})).computedStyle.find(p=>p.name==='height').value);
  const originalHeight = await measuredHeight();
  events.length = 0;
  await call('DOM.setNodeValue',{nodeId:textNode.nodeId,value:temporary});
  await eventually(async () => await renderedText() === temporary);
  assert.ok(await measuredHeight() > originalHeight, 'text edits must relayout the real paragraph');
  assert.ok(events.some(event=>event.method==='DOM.characterDataModified' && event.params.nodeId===textNode.nodeId));
  assert.ok(!events.some(event=>event.method==='DOM.documentUpdated'), 'editing preserves tree identities');
  assert.ok((await call('DOM.getOuterHTML',{nodeId:paragraph.nodeId})).outerHTML.includes('&lt;Temporary&gt; café 你好 🙂'));
  await assert.rejects(call('DOM.setNodeValue',{nodeId:paragraph.nodeId,value:'no element replacement'}), /editable text node/i);
  await assert.rejects(call('DOM.setNodeValue',{nodeId:textNode.nodeId,value:'🙂'.repeat(4097)}), /16 KiB/);
  await call('DOM.setInspectedNode',{nodeId:paragraph.nodeId});
  await evaluate('rake.resetText($0)');
  await eventually(async () => await renderedText() === 'Count: 0');
  await evaluate('rake.undoText($0)');
  await eventually(async () => await renderedText() === temporary);
  await call('DOM.setNodeValue',{nodeId:textNode.nodeId,value:''});
  await eventually(async () => await renderedText() === '');
  await evaluate('rake.undoText($0)');
  await eventually(async () => await renderedText() === temporary);
  await evaluate('rake.resetText($0)');
  await eventually(async () => await renderedText() === 'Count: 0');
  await call('CSS.setStyleSheetText',{styleSheetId:`rake-edit-${paragraph.nodeId}`,text:'display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); align-items: center; column-gap: 4px;'});
  await eventually(async () => (await call('CSS.getComputedStyleForNode',{nodeId:paragraph.nodeId})).computedStyle
    .some(property=>property.name==='grid-template-columns' && property.value==='repeat(2, minmax(0, 1fr))'));
  await call('Rake.resetStyles',{nodeId:paragraph.nodeId});
  const button = nodes.find(node => node.nodeName === 'button' && semantic(node,'increment'));
  assert.ok(button);
  const ax = await call('Accessibility.getPartialAXTree',{nodeId:button.nodeId});
  assert.equal(ax.nodes.find(node => node.backendDOMNodeId === button.nodeId).name.value, 'Increment counter');
  const fullAX = await call('Accessibility.getFullAXTree');
  assert.ok(fullAX.nodes.some(node => node.role.value === 'StaticText' && node.name?.value === 'Count: 0'));
  const object = await call('DOM.resolveNode',{nodeId:button.nodeId});
  const properties = (await call('Runtime.getProperties',{objectId:object.object.objectId})).result;
  assert.ok(JSON.parse(properties.find(p=>p.name==='rakeStyleSources').value.value).length);
  assert.ok(JSON.parse(properties.find(p=>p.name==='rakeHandlers').value.value).some(site=>site.name==='click'));
  await assert.rejects(call('Rake.openSource',{nodeId:button.nodeId,target:{kind:'style',index:999}}), /source location unavailable/i);
  const computed = async () => (await call('CSS.getComputedStyleForNode',{nodeId:button.nodeId})).computedStyle;
  const before = await computed(), original = before.find(p=>p.name==='width').value;
  await call('DOM.setInspectedNode',{nodeId:button.nodeId});
  const selected = await call('Runtime.evaluate',{expression:'$0',contextId:1,objectGroup:'console',throwOnSideEffect:true});
  assert.equal((await call('DOM.requestNode',{objectId:selected.result.objectId})).nodeId,button.nodeId);
  await assert.rejects(call('Runtime.evaluate',{expression:'$0',contextId:99}), /context is stale/i);
  await call('CSS.trackComputedStyleUpdatesForNode',{nodeId:button.nodeId});
  await call('DOM.getOuterHTML',{nodeId:button.nodeId});
  events.length = 0;
  for (let poll = 0; poll < 3; poll++) await call('DOM.getOuterHTML',{nodeId:button.nodeId});
  assert.ok(!events.some(event=>event.method==='CSS.styleSheetChanged'), 'unchanged paged polls must preserve Chrome style editors');
  // Chrome previews and commits edits using returned UTF-16 ranges, before a redraw.
  let edited = await call('CSS.setStyleTexts',{edits:[{styleSheetId:`rake-edit-${button.nodeId}`,range:{startLine:0,startColumn:0,endLine:0,endColumn:0},text:'\n width: 240px;\n'}]});
  assert.equal(edited.styles[0].cssProperties[0].value,'240px', 'acknowledged edit must be returned immediately');
  edited = await call('CSS.setStyleTexts',{edits:[{styleSheetId:`rake-edit-${button.nodeId}`,range:edited.styles[0].range,text:'/* width: 240px; */'}]});
  assert.equal(edited.styles[0].cssProperties[0].disabled,true);
  edited = await call('CSS.setStyleTexts',{edits:[{styleSheetId:`rake-edit-${button.nodeId}`,range:edited.styles[0].range,text:'width: 240px;'}]});
  assert.equal(edited.styles[0].cssProperties[0].disabled,false);
  await evaluate('rake.resetStyles($0)');
  events.length = 0;
  await call('CSS.setStyleSheetText',{styleSheetId:`rake-edit-${button.nodeId}`,text:'width: 240px; border-width: 2px; border-radius: 8px; overflow: hidden;'});
  const changed = await eventually(async () => {
    const properties = await computed();
    // Width can already match an earlier frame; wait for the complete acknowledged edit.
    return [['width','240px'],['border-left-width','2px'],['overflow-x','hidden']]
      .every(([name,value])=>properties.some(p=>p.name===name && p.value===value)) && properties;
  });
  assert.equal(changed.find(p=>p.name==='border-left-width').value,'2px');
  assert.equal(changed.find(p=>p.name==='overflow-x').value,'hidden');
  await call('Rake.resetStyles',{nodeId:button.nodeId});
  await eventually(async () => (await computed()).some(p=>p.name==='width' && p.value===original));
  await evaluate('rake.undoStyles($0)');
  await eventually(async () => (await computed()).some(p=>p.name==='width' && p.value==='240px'));
  const current = flatten((await call('DOM.getDocument',{depth:-1})).root);
  assert.equal(current.find(node=>node.nodeName==='button' && semantic(node,'increment')).nodeId,button.nodeId);
  assert.ok(!events.some(event=>event.method==='DOM.documentUpdated'), 'style edits preserve document identity');
  await call('DOM.focus',{nodeId:button.nodeId});
  await call('Overlay.highlightNode',{nodeId:button.nodeId}); await call('Overlay.hideHighlight');
  console.log(`Native Elements/CDP passed: ${capture.elements.length} boundaries; temporary text/Unicode/empty edits and reset/undo, real relayout, stable IDs, lazy text, copy, sources, AX, style edits/toggles, stable polling, $0, focus and highlight.`);
  }
}
