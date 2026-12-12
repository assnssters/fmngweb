require('./source_paths.cjs').withSourceTemplates(['app_module_detail.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { test } = require('node:test');
const { sourcePath } = require('./source_paths.cjs');
const html = fs.readFileSync(sourcePath('app_module_detail.html'), 'utf8');
const source = html.slice(html.indexOf('  function renderFields()'), html.indexOf('  function applyGuiConfig()'));
const deferred = () => { let resolve; const promise = new Promise(yes => { resolve = yes; }); return {promise,resolve}; };

function fieldsEnvironment(fields, config = {}, platform = 'linux') {
    const nodes = new Map(), calls = [], saves = [], errors = [];
    class Element {
        constructor(tag) { this.tagName = tag; this.children = []; this.handlers = new Map(); this.style = {}; this.attributes = new Map(); this.value = ''; this.disabled = false; }
        set id(id) { this._id = id; nodes.set(id,this); }
        get id() { return this._id; }
        set innerHTML(_) { throw new Error('Use safe DOM nodes'); }
        append(...children) { this.children.push(...children); }
        replaceChildren(...children) { this.children = children; }
        setAttribute(name,value) { this.attributes.set(name,value); }
        addEventListener(name,callback) { this.handlers.set(name,callback); }
        async click() { await this.handlers.get('click')?.(); }
    }
    const host = new Element('div'); host.id = 'module-fields';
    const context = vm.createContext({document:{createElement:tag => new Element(tag)},window:{},
        detail:{config,platform:{os:platform}},stopped:false,updating:false,updatePending:false,
        text:value => value,schemaFields:() => fields,$:id => nodes.get(id),scheduleSave(){},
        async save(values) { saves.push(values); },notice(){},showError:error => errors.push(error)
    });
    context.window.WinMNGFiles = {pick:options => { calls.push(options); return null; }};
    vm.runInContext(source + ';renderFields();',context);
    return {context,nodes,host,calls,saves,errors,browse:index => host.children[index].children.at(-1)};
}

test('module file and folder fields preserve defaults and cancellation, while selected paths save verbatim',async () => {
    const hostile = "/tmp/Tiếng Việt ' \" <img src=x>.iso";
    const env = fieldsEnvironment([{key:'image',type:'file',default:hostile},{key:'disk',type:'directory',default:'/tmp/ổ đĩa'},{key:'alias',type:'folder'}]);
    assert.equal(env.nodes.get('module-field-image').type,'text','server file picker is not a browser upload input');
    assert.equal(env.nodes.get('module-field-image').value,hostile);
    await env.browse(0).click();
    assert.equal(env.calls[0].mode,'file'); assert.equal(env.calls[0].path,'/tmp');
    assert.equal(env.nodes.get('module-field-image').value,hostile,'cancel leaves the existing value');
    assert.equal(env.saves.length,0);
    env.context.window.WinMNGFiles.pick = async options => { env.calls.push(options); return {path:hostile,isDirectory:true}; };
    await env.browse(1).click();
    assert.equal(env.calls[1].mode,'directory'); assert.equal(env.calls[1].path,'/tmp/ổ đĩa');
    assert.equal(env.saves[0].disk,hostile);
    await env.browse(2).click();
    assert.equal(env.calls[2].mode,'directory'); assert.equal(env.saves[1].alias,hostile);
    assert.deepEqual(env.errors,[]);
});

test('module picker derives the initial parent using server native path syntax',async () => {
    for (const [os,value,parent] of [
        ['linux','/tmp/C:\\tệp:ảnh.iso','/tmp'],
        ['linux','/tệp.iso','/'],
        ['windows','C:\\ảnh.iso','C:\\'],
        ['windows','C:/máy ảo/ảnh.iso','C:\\máy ảo'],
        ['windows','\\\\host\\share\\ảnh.iso','\\\\host\\share']
    ]) {
        const env = fieldsEnvironment([{key:'image',type:'file'}],{image:value},os);
        await env.browse(0).click();
        assert.equal(env.calls[0].path,parent,os + ': ' + value);
    }
});

test('module picker rejects double open and stale result after fields reload',async () => {
    const env = fieldsEnvironment([{key:'image',type:'file'}],{image:'/old.iso'});
    const pending = deferred(); env.context.window.WinMNGFiles.pick = options => { env.calls.push(options); return pending.promise; };
    const opening = env.browse(0).click();
    await env.browse(0).click(); assert.equal(env.calls.length,1);
    vm.runInContext('renderFields()',env.context);
    pending.resolve({path:'/late.iso'}); await opening;
    assert.equal(env.nodes.get('module-field-image').value,'/old.iso');
    assert.equal(env.saves.length,0);
});

test('module picker reports unavailable or failed picker and restores retry button',async () => {
    const env = fieldsEnvironment([{key:'image',type:'file'}],{image:'/old.iso'});
    env.context.window.WinMNGFiles = undefined;
    await env.browse(0).click();
    assert.match(env.errors[0].message,/unavailable/); assert.equal(env.browse(0).disabled,false);
    env.context.window.WinMNGFiles = {pick:async () => { throw new Error('Permission denied'); }};
    await env.browse(0).click();
    assert.match(env.errors[1].message,/Permission denied/); assert.equal(env.browse(0).disabled,false);
    assert.equal(env.nodes.get('module-field-image').value,'/old.iso'); assert.equal(env.saves.length,0);
});

});
