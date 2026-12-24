require('./source_paths.cjs').withSourceTemplates(['app_modules.html', 'app_module_detail.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const vm = require('node:vm');
const { test } = require('node:test');
const tick = () => new Promise(resolve => setImmediate(resolve));
const deferred = () => { let resolve, reject; const promise = new Promise((yes,no) => { resolve=yes; reject=no; }); return {promise,resolve,reject}; };
const response = (data,status=200) => ({ok:status>=200&&status<300,status,json:async()=>data});

function environment(filename,fetcher) {
    const html = fs.readFileSync(sourcePath(filename),'utf8');
    const nodes = new Map(), listeners = new Map(), timers = new Map(), events = [], storage = new Map();
    let timerId=0;
    class Element {
        constructor(tag='div') { this.tagName=tag; this.children=[]; this.handlers=new Map(); this.attributes=new Map(); this.style={}; this.dataset={}; this.value=''; this.checked=false; this.hidden=false; this.disabled=false; this.files=[]; this._text=''; this.scrollTop=0; this.scrollHeight=0; this.clientHeight=0; this.classList={add(){},remove(){}}; this.contentWindow={postMessage(){}}; }
        set src(value) { this._src=value; this.sourceAssignments=(this.sourceAssignments||0)+1; }
        get src() { return this._src; }
        set id(value) { this._id=value; nodes.set(value,this); }
        get id() { return this._id; }
        set textContent(value) { this._text=String(value); this.children=[]; }
        get textContent() { return this._text + this.children.map(child=>child.textContent).join(''); }
        set innerHTML(_) { throw new Error('Dynamic HTML assignment is forbidden'); }
        append(...items) { for(const item of items) { if(item.tagName==='#fragment') this.children.push(...item.children); else this.children.push(item); } }
        replaceChildren(...items) { this.children=[]; this._text=''; this.append(...items); }
        setAttribute(key,value) { this.attributes.set(key,String(value)); }
        getAttribute(key) { return this.attributes.get(key); }
        removeAttribute(key) { this.attributes.delete(key); if(key==='src')this._src=undefined; }
        addEventListener(name,fn) { if(!this.handlers.has(name))this.handlers.set(name,[]); this.handlers.get(name).push(fn); }
        async emit(name,event={}) { await Promise.all((this.handlers.get(name)||[]).map(fn=>fn({target:this,currentTarget:this,preventDefault(){},...event}))); }
        querySelectorAll(selector) { const result=[]; for(const child of this.children) { if(selector==='button'&&child.tagName==='button')result.push(child); result.push(...child.querySelectorAll(selector)); } return result; }
        click() { return this.emit('click'); }
        focus() { this.focused=true; }
    }
    for(const match of html.matchAll(/<([a-z][\w-]*)\b([^>]*\bid="([^"]+)"[^>]*)>/gi)) { const node=new Element(match[1].toLowerCase()); node.id=match[3]; node.hidden=/\bhidden(?:\s|$)/.test(match[2]); }
    const currentSection=new Element('span');
    const document={hidden:false,title:'WinMNG',getElementById:id=>nodes.get(id)||null,querySelector:selector=>selector==='.nav-current-section'?currentSection:null,createElement:tag=>new Element(tag),createDocumentFragment:()=>new Element('#fragment'),addEventListener(name,fn){listeners.set(`document:${name}`,fn);}};
    const window={WinMNGSettings:{t:(_,fallback)=>fallback,registerTranslations(){}},addEventListener(name,fn){listeners.set(name,fn);},dispatchEvent(event){events.push(event.type);listeners.get(event.type)?.(event);}};
    class FormData { constructor(){this.entries=[];} append(...args){this.entries.push(args);} }
    class XHR {
        static instances=[];
        constructor(){this.upload={};XHR.instances.push(this);}
        open(method,url){this.method=method;this.url=url;}
        send(form){this.form=form;}
        complete(data,status=200){this.status=status;this.responseText=JSON.stringify(data);this.onload();}
        abort(){this.onabort?.();}
    }
    const requests=[];
    const context=vm.createContext({window,document,AbortController,DOMException,Event,URL,localStorage:{getItem:key=>storage.get(key)||null,setItem:(key,value)=>storage.set(key,value)},FormData,XMLHttpRequest:XHR,location:{origin:'http://localhost',href:''},confirm:()=>true,
        setTimeout(fn,delay){const id=++timerId;timers.set(id,{fn,delay});return id;},clearTimeout(id){timers.delete(id);},
        fetch(url,options={}){requests.push({url,options});return fetcher(url,options);}});
    if(nodes.has('module-filter'))nodes.get('module-filter').value='all';
    if(nodes.has('module-log-auto'))nodes.get('module-log-auto').checked=true;
    const scripts=Array.from(html.matchAll(/<script>([\s\S]*?)<\/script>/g));
    const source=scripts.at(-1)[1].replace('{{ module_id|tojson }}','"test-module"');
    vm.runInContext(source,context);
    return {context,nodes,requests,XHR,listeners,timers,events,storage,currentSection};
}
const manifest={id:'test-module',name:'Module tiếng Việt',version:'1.0',html:'<p>GUI</p>',ui:{fields:[{key:'message',type:'text'}],actions:[{id:'run',label:'Run'}]}};
const detail=()=>({manifest,config:{message:'đã lưu'},running:false,platform:{os:'linux',arch:'x64'}});

test('module iframe permits the installed GUI to enter fullscreen',()=>{
    const html=fs.readFileSync(sourcePath('app_module_detail.html'),'utf8');
    const iframe=html.match(/<iframe\b[^>]*\bid="module-gui"[^>]*>/)?.[0];
    assert.ok(iframe,'module GUI iframe exists');
    assert.match(iframe,/\ballow="fullscreen"/);assert.match(iframe,/\ballowfullscreen(?:\s|>)/);
});

test('GUI module opens its full interface in the iframe',async()=>{
    const hostile='Tiếng Việt <img src=x onerror=alert(1)> 😀';
    const env=environment('app_module_detail.html',async url=>{
        if(url.startsWith('/api/modules/detail'))return response({...detail(),manifest:{...manifest,name:hostile}});
        throw new Error('unexpected request '+url);
    });await new Promise(resolve => setTimeout(resolve, 0));
    const frame=env.nodes.get('module-gui');
    assert.equal(env.nodes.get('module-name').textContent,hostile);
    assert.equal(frame.hidden,false);
    assert.equal(frame.src,'/app_modules/test-module/gui_frame');
    assert.equal(env.context.document.title,'WinMNG '+hostile);
    assert.equal(env.nodes.get('module-running').textContent,'Stopped');
});

test('module without GUI shows error instead of iframe',async()=>{
    const env=environment('app_module_detail.html',async()=>response({...detail(),manifest:{id:'test-module',ui:manifest.ui}}));await tick();
    assert.equal(env.nodes.get('module-gui').hidden,true);
    assert.equal(env.nodes.get('module-status').textContent.includes('Update the module'),true);
    assert.equal(env.nodes.get('module-status').dataset.error,'true');
});

test('module with no html/gui fields shows error',async()=>{
    const env=environment('app_module_detail.html',async()=>response({...detail(),manifest:{id:'test-module'}}));await tick();
    assert.equal(env.nodes.get('module-gui').hidden,true);
    assert.match(env.nodes.get('module-status').textContent,/Update the module/);
});

test('module store page has no back link to store from detail',async()=>{
    const html=fs.readFileSync(sourcePath('app_module_detail.html'),'utf8');
    assert.doesNotMatch(html,/← Modules/);
    assert.doesNotMatch(html,/href="\/app_modules"/);
});

test('modules store listing works',async()=>{
    const hostile=`Mô-đun ' "><img src=x onerror=alert(1)>`;
    const env=environment('app_modules.html',async()=>response({modules:[{id:'first',name:hostile,version:'1',running:true},{id:'second',name:'Khác',running:false}]}));
    await tick();
    assert.equal(env.nodes.get('module-count').textContent,'2 / 2');
    assert.ok(env.nodes.get('modules-list').textContent.includes(hostile));
    env.nodes.get('module-filter').value='running';await env.nodes.get('module-filter').emit('change');
    assert.equal(env.nodes.get('module-count').textContent,'1 / 2');
    env.nodes.get('module-search').value='không tồn tại';await env.nodes.get('module-search').emit('input');
    assert.equal(env.nodes.get('module-count').textContent,'0 / 2');
});

test('module store loading and refresh error handling',async()=>{
    const first=deferred(),second=deferred();let calls=0;
    const env=environment('app_modules.html',()=>++calls===1?first.promise:second.promise);
    await Promise.resolve();
    first.resolve(response({modules:[]}));await tick();
    assert.equal(env.nodes.get('modules-list').textContent,'No modules installed');
    const refreshing=env.nodes.get('module-refresh').emit('click');second.resolve(response({error:'offline'},503));await refreshing;
    assert.equal(env.nodes.get('modules-list').textContent,'No modules installed','a failed refresh keeps the previous list');
    assert.equal(env.nodes.get('module-list-error').textContent,'Could not load modules: offline');
    assert.equal(env.nodes.get('module-list-error').hidden,false);
});

test('package installation suppresses double submit and reports progress',async()=>{
    const env=environment('app_modules.html',async()=>response({modules:[]}));await tick();
    env.nodes.get('module-file').files=[{name:'gói.zip',size:2048}];
    const first=env.nodes.get('module-import').emit('click');
    await env.nodes.get('module-import').emit('click');
    assert.equal(env.XHR.instances.length,1);
    const xhr=env.XHR.instances[0];assert.equal(xhr.url,'/api/modules/import');
    xhr.upload.onprogress({lengthComputable:true,loaded:1024,total:2048});
    assert.equal(env.nodes.get('module-import-progress').value,50);
    xhr.complete({error:'archive invalid'},400);await first;
    assert.equal(env.nodes.get('module-import').disabled,false);
    assert.equal(env.nodes.get('module-pick').disabled,false);
    assert.ok(env.nodes.get('module-import-status').textContent.includes('archive invalid'));
    assert.equal(env.nodes.get('module-import-status').dataset.error,'true');
});

});
