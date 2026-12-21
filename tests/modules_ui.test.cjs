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
        fetch(url,options={}){requests.push({url,options});return fetcher(url,options);}
    });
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

test('GUI modules open their full interface and keep the same iframe when switching management tabs',async()=>{
    const hostile='Tiếng Việt <img src=x onerror=alert(1)> 😀';
    const env=environment('app_module_detail.html',async url=>{
        if(url.startsWith('/api/modules/detail'))return response({...detail(),manifest:{...manifest,name:hostile}});
        if(url.startsWith('/api/modules/logs'))return response({lines:[]});
        throw new Error('unexpected request '+url);
    });await tick();
    const frame=env.nodes.get('module-gui'), contentWindow=frame.contentWindow;
    assert.equal(env.nodes.get('module-tab-interface').getAttribute('aria-selected'),'true');
    assert.equal(env.nodes.get('module-panel-interface').hidden,false);
    assert.equal(env.nodes.get('module-panel-overview').hidden,true);
    assert.equal(frame.hidden,false);assert.equal(frame.src,'/app_modules/test-module/gui_frame');
    assert.equal(env.currentSection.textContent,hostile);assert.equal(env.context.document.title,'WinMNG '+hostile);
    await env.nodes.get('module-tab-overview').emit('click');
    assert.equal(env.nodes.get('module-panel-interface').hidden,true);
    assert.equal(env.nodes.get('module-panel-overview').hidden,false);
    await env.nodes.get('module-tab-output').emit('click');await tick();
    await env.nodes.get('module-tab-interface').emit('click');
    assert.equal(env.nodes.get('module-panel-interface').hidden,false);
    assert.equal(frame.sourceAssignments,1,'switching tabs does not navigate or replace the GUI');
    assert.equal(frame.contentWindow,contentWindow);
});

test('HTML kind/type uses the default GUI while a module without GUI opens configuration and skips hidden interface',async()=>{
    for(const gui of [{kind:'HTML'},{type:'hTmL'}]) {
        const env=environment('app_module_detail.html',async()=>response({...detail(),manifest:{id:'test-module',gui}}));await tick();
        assert.equal(env.nodes.get('module-tab-interface').hidden,false);
        assert.equal(env.nodes.get('module-tab-interface').getAttribute('aria-selected'),'true');
        assert.equal(env.nodes.get('module-gui').src,'/app_modules/test-module/gui_frame');
    }
    const env=environment('app_module_detail.html',async()=>response({...detail(),manifest:{id:'test-module',ui:manifest.ui}}));await tick();
    assert.equal(env.nodes.get('module-tab-interface').hidden,true);assert.equal(env.nodes.get('module-gui').hidden,true);
    assert.equal(env.nodes.get('module-gui').sourceAssignments,undefined);
    assert.equal(env.nodes.get('module-tab-overview').getAttribute('aria-selected'),'true');
    assert.equal(env.nodes.get('module-panel-overview').hidden,false);
    await env.nodes.get('module-tab-overview').emit('keydown',{key:'ArrowLeft'});
    assert.equal(env.nodes.get('module-tab-update').getAttribute('aria-selected'),'true');
    await env.nodes.get('module-tab-update').emit('keydown',{key:'Home'});
    assert.equal(env.nodes.get('module-tab-overview').getAttribute('aria-selected'),'true');
    assert.equal(env.nodes.get('module-tab-overview').focused,true);
});

test('missing GUI opens editable legacy settings without a 404 iframe or a back link',async()=>{
    const config={ram:768,network:true,disk:"/tmp/ổ đĩa ' thử.raw",unset:null,extra:{kept:true}};
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response({manifest:{id:'test-module',gui:{file:'missing.html'},ui:{fields:[]}},config,gui_available:false,gui_error:'missing GUI'});
        if(url==='/api/modules/config')return response({config:JSON.parse(options.body).values});
        throw new Error('unexpected request '+url);
    });await tick();
    assert.equal(env.nodes.get('module-gui').sourceAssignments,undefined);
    assert.equal(env.nodes.get('module-tab-interface').hidden,true);
    assert.equal(env.nodes.get('module-tab-overview').getAttribute('aria-selected'),'true');
    assert.match(env.nodes.get('module-status').textContent,/Update the module/);
    assert.equal(env.nodes.get('module-field-ram').value,'768');
    assert.equal(env.nodes.get('module-field-network').checked,true);
    assert.equal(env.nodes.has('module-field-unset'),false);
    env.nodes.get('module-field-ram').value='896';await env.nodes.get('module-save').emit('click');
    const saved=JSON.parse(env.requests.find(item=>item.url==='/api/modules/config').options.body).values;
    assert.equal(saved.ram,896);assert.equal(saved.disk,config.disk);assert.deepEqual(saved.extra,config.extra);assert.equal(saved.unset,null);
    assert.doesNotMatch(fs.readFileSync(sourcePath('app_module_detail.html'),'utf8'),/← Modules|href="\/app_modules"/);
});

test('configuration and GUI drafts roundtrip without stale iframe values overwriting fields',async()=>{
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response(detail());
        if(url==='/api/modules/config')return response({config:JSON.parse(options.body).values});
        throw new Error('unexpected request '+url);
    });await tick();
    const frame=env.nodes.get('module-gui');let guiDraft={message:'GUI draft 😀'};
    frame.contentWindow.moduleGetConfig=()=>guiDraft;
    frame.contentWindow.moduleApplyConfig=values=>{guiDraft={...values};};
    await env.nodes.get('module-tab-overview').emit('click');
    assert.equal(env.nodes.get('module-field-message').value,'GUI draft 😀');
    env.nodes.get('module-field-message').value='configuration draft Việt';
    await env.nodes.get('module-tab-files').emit('click');
    assert.equal(guiDraft.message,'configuration draft Việt');
    await env.nodes.get('module-tab-overview').emit('click');
    env.nodes.get('module-field-message').value='saved from configuration';
    await env.nodes.get('module-save').emit('click');
    assert.equal(JSON.parse(env.requests.at(-1).options.body).values.message,'saved from configuration');
    assert.equal(guiDraft.message,'saved from configuration');
});

test('module list filters status and hostile Unicode labels using text nodes',async()=>{
    const hostile=`Mô-đun ' "><img src=x onerror=alert(1)>`;
    const env=environment('app_modules.html',async()=>response({modules:[{id:'first',name:hostile,version:'1',running:true},{id:'second',name:'Khác',running:false}]}));
    await tick();
    assert.equal(env.nodes.get('module-count').textContent,'2 / 2');
    assert.ok(env.nodes.get('modules-list').textContent.includes(hostile));
    env.nodes.get('module-filter').value='running';await env.nodes.get('module-filter').emit('change');
    assert.equal(env.nodes.get('module-count').textContent,'1 / 2');
    env.nodes.get('module-search').value='không tồn tại';await env.nodes.get('module-search').emit('input');
    assert.equal(env.nodes.get('module-count').textContent,'0 / 2');
    await env.nodes.get('modules-tab-install').emit('keydown',{key:'ArrowLeft'});
    assert.equal(env.nodes.get('modules-tab-installed').getAttribute('aria-selected'),'true');
    assert.equal(env.nodes.get('modules-tab-installed').focused,true);
});

test('module list shows one loading message, then an empty state, and keeps the last list on a refresh error',async()=>{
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
test('package installation suppresses double submit, reports progress and releases controls on error',async()=>{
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

test('detail loads files only on demand, renders bounded pages, and ignores old directory responses',async()=>{
    const pending=[];
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response(detail());
        if(url==='/api/modules/files/list'){const item=deferred();pending.push({item,path:JSON.parse(options.body).path});return item.promise;}
        throw new Error('unexpected request '+url);
    });await tick();
    assert.equal(env.requests.length,1,'interface does not request hidden files or logs');
    await env.nodes.get('module-tab-files').emit('click');
    assert.equal(pending.length,1);
    pending[0].item.resolve(response({path:'',items:Array.from({length:350},(_,i)=>({name:'file-'+i,is_dir:false}))}));await tick();
    assert.equal(env.nodes.get('module-files').children.length,100);
    await env.nodes.get('module-files-next').emit('click');
    assert.equal(env.nodes.get('module-file-count').textContent,'101–200 / 350');
    assert.equal(env.nodes.get('module-files').children.length,100);
    env.nodes.get('module-file-filter').value='file-349';await env.nodes.get('module-file-filter').emit('input');
    assert.equal(env.nodes.get('module-files').children.length,1);
    assert.equal(env.nodes.get('module-file-count').textContent,'1–1 / 1');
    const older=env.nodes.get('module-file-refresh').emit('click');
    const newer=env.nodes.get('module-file-refresh').emit('click');
    pending[2].item.resolve(response({path:'latest',items:[{name:'mới',is_dir:false}]}));await newer;
    pending[1].item.resolve(response({path:'old',items:[{name:'cũ',is_dir:false}]}));await older;
    assert.equal(env.nodes.get('module-file-path').textContent,'/latest');
    assert.ok(env.nodes.get('module-files').textContent.includes('mới'));
});

test('configuration saves are serialized and action duplicates are rejected before request',async()=>{
    const config=[],action=deferred();
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response(detail());
        if(url==='/api/modules/config'){const item=deferred();config.push({item,values:JSON.parse(options.body).values});return item.promise;}
        if(url==='/api/modules/action')return action.promise;
        throw new Error('unexpected request '+url);
    });await tick();
    const first=env.context.window.moduleSaveConfig({message:'đầu'});
    const second=env.context.window.moduleSaveConfig({message:'cuối'});await tick();
    assert.equal(config.length,1);
    config[0].item.resolve(response({config:config[0].values}));await first;await tick();
    assert.equal(config.length,2);assert.equal(config[1].values.message,'cuối');
    config[1].item.resolve(response({config:config[1].values}));await second;
    const run=env.context.window.moduleAction('run');await tick();
    await assert.rejects(env.context.window.moduleAction('run'),/already in progress/);
    config[2].item.resolve(response({config:config[2].values}));await tick();
    assert.equal(env.requests.filter(item=>item.url==='/api/modules/action').length,1);
    action.resolve(response({stdout:'xong'}));await run;
    assert.ok(env.nodes.get('module-log').textContent.includes('xong'));
    assert.equal(env.nodes.get('module-actions').children[0].disabled,false);
});

test('ZIP update sends explicit module ID once and restores retry controls on running conflict',async()=>{
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response(detail());
        if(url==='/api/modules/config')return response({config:JSON.parse(options.body).values});
        throw new Error('unexpected request '+url);
    });await tick();
    env.nodes.get('module-update-file').files=[{name:'update.zip',size:2048}];
    const first=env.nodes.get('module-update-submit').emit('click');
    await env.nodes.get('module-update-submit').emit('click');await tick();
    assert.equal(env.XHR.instances.length,1);
    const xhr=env.XHR.instances[0];assert.equal(xhr.url,'/api/modules/update');
    assert.deepEqual(xhr.form.entries[0],['id','test-module']);
    xhr.upload.onprogress({lengthComputable:true,loaded:2048,total:2048});
    assert.equal(env.nodes.get('module-update-status').textContent,'Updating…');
    xhr.complete({error:'Module is running'},409);await first;
    assert.equal(env.nodes.get('module-update-submit').disabled,false);
    assert.equal(env.nodes.get('module-update-pick').disabled,false);
    assert.equal(env.nodes.get('module-update-status').dataset.error,'true');
    assert.match(env.nodes.get('module-update-status').textContent,/running or an installation is busy/);
    assert.equal(env.nodes.get('module-update-file').files[0].name,'update.zip','failed upload remains selected for retry');
});

test('ZIP success refreshes the manifest and keeps the latest explicit configuration',async()=>{
    let version='1.0',config={message:'đã lưu'};
    const env=environment('app_module_detail.html',async(url,options)=>{
        if(url.startsWith('/api/modules/detail'))return response({...detail(),manifest:{...manifest,version},config});
        if(url==='/api/modules/config'){config=JSON.parse(options.body).values;return response({config});}
        throw new Error('unexpected request '+url);
    });await tick();
    await env.context.window.moduleSaveConfig({message:'giữ dữ liệu tiếng Việt 😀'});
    assert.equal(env.nodes.get('module-field-message').value,'giữ dữ liệu tiếng Việt 😀');
    env.nodes.get('module-update-file').files=[{name:'new.zip',size:1024}];
    const updating=env.nodes.get('module-update-submit').emit('click');await tick();
    version='2.0';env.XHR.instances[0].complete({status:'ok',module_id:'test-module',updated:true});await updating;
    assert.equal(env.nodes.get('module-update-status').textContent,'Update complete');
    assert.ok(env.nodes.get('module-meta').textContent.includes('2.0'));
    assert.equal(config.message,'giữ dữ liệu tiếng Việt 😀');
    assert.equal(env.nodes.get('module-field-message').value,'giữ dữ liệu tiếng Việt 😀');
    assert.equal(env.nodes.get('module-update-file').value,'');
});

test('output polling pauses outside its tab and when the page becomes hidden',async()=>{
    const env=environment('app_module_detail.html',async url=>{
        if(url.startsWith('/api/modules/detail'))return response(detail());
        if(url.startsWith('/api/modules/logs'))return response({lines:['dòng mới']});
        throw new Error('unexpected request '+url);
    });await tick();
    await env.nodes.get('module-tab-output').emit('click');await tick();
    assert.equal(env.nodes.get('module-log').textContent,'dòng mới');
    assert.equal(Array.from(env.timers.values()).filter(timer=>timer.delay===2500).length,1);
    await env.nodes.get('module-tab-overview').emit('click');
    assert.equal(Array.from(env.timers.values()).filter(timer=>timer.delay===2500).length,0);
    await env.nodes.get('module-tab-output').emit('click');await tick();
    env.context.document.hidden=true;env.listeners.get('document:visibilitychange')();
    assert.equal(Array.from(env.timers.values()).filter(timer=>timer.delay===2500).length,0);
});

test('store pastes a repository URL, renders hostile labels safely and filters the fetched catalog',async()=>{
    const hostile='<img onerror="alert(1)"> Mô-đun 😀';
    const env=environment('app_modules.html',async(url,options)=>url==='/api/modules/store/catalog' ? response({source:'http://localhost/repo/index.json',name:'Kho Việt',modules:[{id:'safe',name:hostile,description:'Việt',installed_version:null,versions:[{version:'2.0',url:'http://localhost/v2.zip'},{version:'1.0',url:'http://localhost/v1.zip'}]}]}) : response({modules:[]}));await tick();
    env.nodes.get('module-store-search').value='http://localhost/repo/';await env.nodes.get('module-store-search-form').emit('submit');
    assert.equal(env.nodes.get('module-store-list').children.length,1);
    assert.ok(env.nodes.get('module-store-list').textContent.includes(hostile));
    assert.equal(env.nodes.get('module-store-status').textContent,'Kho Việt');
    assert.equal(JSON.parse(env.requests.find(item=>item.url==='/api/modules/store/catalog').options.body).url,'http://localhost/repo/');
    assert.deepEqual(JSON.parse(env.storage.get('winmng.module.repositories.v1')),['http://localhost/repo/index.json']);
    env.nodes.get('module-store-search').value='không có';await env.nodes.get('module-store-search').emit('input');
    assert.equal(env.nodes.get('module-store-list').textContent,'No matching store modules');
    env.nodes.get('module-store-search').value='việt';await env.nodes.get('module-store-search').emit('input');
    assert.ok(env.nodes.get('module-store-list').textContent.includes(hostile));
});

test('store install pins selected version and expected installed version, suppressing duplicate clicks',async()=>{
    const pending=deferred();let installed=null;
    const catalog=()=>({source:'https://example.test/index.json',name:'Store',modules:[{id:'safe',name:'Safe',installed_version:installed,versions:[{version:'2.0',url:'https://example.test/v2.zip'},{version:'1.0',url:'https://example.test/v1.zip'}]}]});
    const env=environment('app_modules.html',async(url,options)=>{
        if(url==='/api/modules/store/catalog')return response(catalog());
        if(url==='/api/modules/store/install')return pending.promise;
        return response({modules:installed ? [{id:'safe',version:installed}] : []});
    });await tick();env.nodes.get('module-store-search').value='https://example.test';await env.nodes.get('module-store-search-form').emit('submit');
    const actions=env.nodes.get('module-store-list').children[0].children.at(-1),select=actions.children[0],button=actions.children[1];
    select.value='1.0';await select.emit('change');const first=button.emit('click');await button.emit('click');
    const requests=env.requests.filter(item=>item.url==='/api/modules/store/install');assert.equal(requests.length,1);
    assert.deepEqual(JSON.parse(requests[0].options.body),{url:'https://example.test/index.json',id:'safe',version:'1.0',expected_version:null});
    installed='1.0';pending.resolve(response({module_id:'safe'}));await first;
    assert.deepEqual(env.events,['winmng:modules-changed']);
    assert.ok(env.nodes.get('module-store-list').textContent.includes('Installed version: 1.0'));
    assert.equal(env.nodes.get('module-store-status').textContent,'Installed successfully');
});

test('store conflict refreshes installed version before retry and failed operations restore controls',async()=>{
    let installed='1.0',catalogRequests=0;
    const env=environment('app_modules.html',async(url,options)=>{
        if(url==='/api/modules/store/catalog'){catalogRequests++;return response({source:'https://example.test/index.json',modules:[{id:'safe',installed_version:installed,versions:[{version:'2.0'},{version:'1.0'}]}]});}
        if(url==='/api/modules/store/install'){assert.equal(JSON.parse(options.body).expected_version,'1.0');installed='2.0';return response({error:'Installed version changed; refresh'},409);}
        return response({modules:[]});
    });await tick();env.nodes.get('module-store-search').value='https://example.test';await env.nodes.get('module-store-search-form').emit('submit');
    await env.nodes.get('module-store-list').children[0].children.at(-1).children[1].emit('click');
    assert.equal(catalogRequests,2);assert.equal(env.nodes.get('module-store-status').dataset.error,'true');
    const actions=env.nodes.get('module-store-list').children[0].children.at(-1);assert.equal(actions.children[1].disabled,true,'already-installed version disabled after conflict');assert.equal(actions.children.at(-1).disabled,false,'uninstall available');
    assert.deepEqual(env.events,[]);
});

test('store uninstall refreshes catalog and installed tabs and emits drawer notification',async()=>{
    let installed='1.0';
    const env=environment('app_modules.html',async(url,options)=>{
        if(url==='/api/modules/store/catalog')return response({source:'http://localhost/index.json',modules:[{id:'safe',installed_version:installed,versions:[{version:'1.0'}]}]});
        if(url==='/api/modules/delete'){assert.deepEqual(JSON.parse(options.body),{id:'safe'});installed=null;return response({status:'ok'});}
        return response({modules:installed ? [{id:'safe',version:installed}] : []});
    });await tick();env.nodes.get('module-store-search').value='http://localhost';await env.nodes.get('module-store-search-form').emit('submit');
    await env.nodes.get('module-store-list').children[0].children.at(-1).children.at(-1).emit('click');
    assert.deepEqual(env.events,['winmng:modules-changed']);assert.equal(env.nodes.get('module-store-status').textContent,'Uninstalled successfully');
    assert.equal(env.nodes.get('module-count').textContent,'0 / 0');
});

test('store ignores an older catalog response, refuses credential URLs and cancels in-flight work on pagehide',async()=>{
    const pending=[];const env=environment('app_modules.html',async(url,options)=>{if(url==='/api/modules/store/catalog'){const request=deferred();pending.push({request,signal:options.signal});return request.promise;}return response({modules:[]});});await tick();
    env.nodes.get('module-store-search').value='https://first.test';const first=env.nodes.get('module-store-search-form').emit('submit');
    env.nodes.get('module-store-search').value='https://second.test';const second=env.nodes.get('module-store-search-form').emit('submit');
    pending[1].request.resolve(response({source:'https://second.test/index.json',name:'New',modules:[]}));await second;
    pending[0].request.resolve(response({source:'https://first.test/index.json',name:'Old',modules:[]}));await first;
    assert.equal(env.nodes.get('module-store-status').textContent,'New');assert.equal(pending[0].signal.aborted,true);
    env.nodes.get('module-store-search').value='https://user:secret@host.test';await env.nodes.get('module-store-search-form').emit('submit');
    assert.equal(pending.length,2);assert.equal(env.nodes.get('module-store-status').dataset.error,'true');
    env.nodes.get('module-store-search').value='https://third.test';const third=env.nodes.get('module-store-search-form').emit('submit');env.listeners.get('pagehide')();
    assert.equal(pending[2].signal.aborted,true);pending[2].request.resolve(response({source:'https://third.test',name:'Hidden',modules:[]}));await third;
    assert.notEqual(env.nodes.get('module-store-status').textContent,'Hidden');
});

test('mutation supersedes pending catalog and installed-list fetches and refreshes its original repository',async()=>{
    const oldList=deferred(),oldCatalog=deferred(),install=deferred();let listCount=0,catalogCount=0,installed=null;
    const catalog=source=>({source,modules:[{id:'safe',installed_version:installed,versions:[{version:'1.0'}]}]});
    const env=environment('app_modules.html',async(url,options)=>{
        if(url==='/api/modules/list')return ++listCount===1 ? oldList.promise : response({modules:[{id:'safe',version:'1.0'}]});
        if(url==='/api/modules/store/catalog'){catalogCount++;return catalogCount===2 ? oldCatalog.promise : response(catalog(JSON.parse(options.body).url));}
        if(url==='/api/modules/store/install')return install.promise;
        throw new Error(url);
    });await tick();env.nodes.get('module-store-search').value='https://first.test';await env.nodes.get('module-store-search-form').emit('submit');
    env.nodes.get('module-store-search').value='https://second.test';const fetching=env.nodes.get('module-store-search-form').emit('submit');
    const installing=env.nodes.get('module-store-list').children[0].children.at(-1).children[1].emit('click');
    assert.equal(env.nodes.get('module-store-search').disabled,true);
    oldCatalog.resolve(response(catalog('https://second.test')));await fetching;installed='1.0';install.resolve(response({module_id:'safe'}));await installing;
    oldList.resolve(response({modules:[]}));await tick();
    assert.equal(env.nodes.get('module-count').textContent,'1 / 1');assert.ok(env.nodes.get('module-store-list').textContent.includes('Installed version: 1.0'));
    const catalogs=env.requests.filter(item=>item.url==='/api/modules/store/catalog');assert.equal(JSON.parse(catalogs.at(-1).options.body).url,'https://first.test/');
    assert.equal(env.nodes.get('module-store-search').disabled,false);
});

});
