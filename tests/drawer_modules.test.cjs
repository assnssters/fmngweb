const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const test = require('node:test');
const source = fs.readFileSync(path.join(__dirname, '../static/navigation.js'), 'utf8');
const tick = () => new Promise(resolve => setImmediate(resolve));
const response = (body,status=200) => ({ok:status<400,status,json:async()=>body});
const deferred = () => { let resolve;const promise=new Promise(done=>resolve=done);return {promise,resolve}; };
function fixture(fetcher,options={}) {
    const nodes=new Map(), events=new Map(), storage=new Map(), requests=[], timers=new Map();
    let timer=0;
    class Element {
        constructor(tag='div'){this.tagName=tag;this.children=[];this.dataset={};this.attrs={};this.handlers={};this.classes=new Set();this.style={setProperty:(key,value)=>this.style[key]=value};this.classList={contains:key=>this.classes.has(key),toggle:(key,on)=>on?this.classes.add(key):this.classes.delete(key)};this.disabled=false;this._text='';}
        set textContent(value){this._text=String(value);this.children=[];}
        get textContent(){return this._text+this.children.map(node=>node.textContent).join('');}
        set innerHTML(_){throw new Error('unsafe HTML');}
        setAttribute(key,value){this.attrs[key]=String(value);}
        getAttribute(key){return this.attrs[key];}
        addEventListener(key,fn){this.handlers[key]=fn;}
        emit(key,event={}){return this.handlers[key]?.({isPrimary:true,pointerId:1,pointerType:'touch',preventDefault(){this.prevented=true;},...event});}
        append(...children){for(const child of children){if(child.tagName==='#fragment')this.append(...[...child.children]);else{child.parentElement=this;this.children.push(child);}}}
        replaceChildren(...children){this.children=[];this._text='';this.append(...children);}
        insertBefore(row,target){const old=row.parentElement;old.children.splice(old.children.indexOf(row),1);const index=target?this.children.indexOf(target):-1;this.children.splice(index<0?this.children.length:index,0,row);row.parentElement=this;}
        get nextSibling(){return this.parentElement?.children[this.parentElement.children.indexOf(this)+1]||null;}
        closest(){let node=this;while(node&&!node.dataset.moduleId)node=node.parentElement;return node;}
        focus(){document.activeElement=this;}
        setPointerCapture(pointer){this.captured=pointer;}
        querySelector(selector){return this.children.find(item=>item.className==='close-btn');}
        querySelectorAll(){return this.children;}
        contains(node){return this.children.includes(node);}
    }
    const element=(id,tag)=>{const node=new Element(tag);nodes.set(id,node);return node;};
    const prefix=options.prefix||'', origin='https://relay.invalid';
    const builtin=['/','/shell','/monitor','/module_store'].map((route,i)=>{const link=element('builtin-'+i,'a');link.href=origin+prefix+route;link.dataset.sectionPath=route;if(route==='/module_store')link.dataset.section='modules';return link;});
    const drawer=element('side-drawer'),close=element('close','button');close.className='close-btn';drawer.append(close,...builtin);
    ['drawer-overlay','drawer-toggle','drawer-resize','drawer-module-status','drawer-module-refresh'].forEach(id=>element(id));
    const list=element('drawer-module-links','ul');drawer.append(list);
    const document={activeElement:null,documentElement:{classList:{contains:()=>false}},getElementById:id=>nodes.get(id),querySelectorAll:()=>builtin,addEventListener:(key,fn)=>events.set('document:'+key,fn),createElement:tag=>new Element(tag),createDocumentFragment:()=>new Element('#fragment'),elementFromPoint:()=>document.point};
    const location={pathname:prefix+(options.current||'/shell'),href:origin+prefix+(options.current||'/shell')};
    const window={innerWidth:options.width||1024,WinMNGSettings:{registerTranslations(){},t:(_,fallback)=>fallback},confirm:()=>options.confirm!==false,addEventListener:(key,fn)=>events.set(key,fn),dispatchEvent:event=>events.get(event.type)?.(event),fetch:async(url,init={})=>{requests.push({url,init});return fetcher(url,init);}};
    vm.runInNewContext(source,{window,document,location,URL,AbortController,CustomEvent:class{constructor(type){this.type=type;}},localStorage:{getItem:key=>storage.get(key)||null,setItem:(key,value)=>storage.set(key,value)},setTimeout(fn){timers.set(++timer,fn);return timer;},clearTimeout:id=>timers.delete(id)});
    return {nodes,events,storage,requests,document,window,location,builtin,list,drawer,timers};
}
test('installed drawer tabs preserve dotted IDs, Unicode names and relay routing using DOM nodes',async()=>{
    const name='Tiếng Việt "<img onerror=alert(1)> 😀';
    const f=fixture(async()=>response({modules:[{id:'qemu.x64',name,version:'1.2'},{id:'.hidden',name:'hidden'},{id:'../escape',name:'bad'}]}),{prefix:'/winmng/client/web',current:'/app_modules/qemu.x64'});
    await tick();assert.equal(f.list.children.length,1);const row=f.list.children[0];
    assert.equal(row.dataset.moduleId,'qemu.x64');assert.ok(row.textContent.includes(name));
    assert.equal(row.children[1].href,'https://relay.invalid/winmng/client/web/app_modules/qemu.x64');
    assert.equal(row.children[1].getAttribute('aria-current'),'page');
    assert.equal(f.builtin.length,4);assert.ok(f.builtin.every(link=>link.children.length===0),'builtins have no uninstall control');
});
test('drawer sizing supports pointer and keyboard, persists and clamps on viewport resize',()=>{
    const f=fixture(async()=>response({modules:[]}));const resize=f.nodes.get('drawer-resize');
    assert.equal(resize.attrs['aria-valuenow'],'360');resize.emit('pointerdown',{clientX:520});assert.equal(resize.captured,1);
    resize.emit('pointermove',{clientX:900});assert.equal(resize.attrs['aria-valuenow'],'640');resize.emit('pointerup');assert.equal(f.drawer.classes.has('resizing'),false);
    resize.emit('keydown',{key:'Home'});assert.equal(resize.attrs['aria-valuenow'],'240');resize.emit('keydown',{key:'ArrowRight'});assert.equal(resize.attrs['aria-valuenow'],'260');
    f.window.innerWidth=200;f.events.get('resize')();assert.equal(resize.attrs['aria-valuenow'],'188');
    f.window.innerWidth=1200;f.events.get('resize')();assert.equal(resize.attrs['aria-valuenow'],'260');
    assert.ok([...f.storage.values()].includes('260'));
});
test('module drag and keyboard reorder preserve builtins and refresh retains order',async()=>{
    const f=fixture(async()=>response({modules:['one','two','three'].map(id=>({id,name:id}))}));await tick();
    const one=f.list.children[0],grip=one.children[0];grip.emit('keydown',{key:'End'});
    assert.deepEqual(f.list.children.map(row=>row.dataset.moduleId),['two','three','one']);
    grip.emit('pointerdown');f.document.point=f.list.children[0].children[1];grip.emit('pointermove',{clientX:20,clientY:30});grip.emit('pointerup');
    assert.deepEqual(f.list.children.map(row=>row.dataset.moduleId),['one','two','three']);
    f.list.children[2].children[0].emit('keydown',{key:'Home'});await f.window.WinMNGNavigation.refreshModules();
    assert.deepEqual(f.list.children.map(row=>row.dataset.moduleId),['three','one','two']);assert.equal(f.builtin.length,4);
});
test('uninstall suppresses duplicate mutation, refreshes tabs and returns active tab to store',async()=>{
    const pending=deferred();let installed=true;
    const f=fixture(async url=>url.endsWith('/delete')?pending.promise:response({modules:installed?[{id:'qemu',name:'QEMU'}]:[]}),{current:'/app_modules/qemu',prefix:'/winmng/id/web'});await tick();
    const remove=f.list.children[0].children[2];const first=remove.emit('click');remove.emit('click');assert.equal(f.requests.filter(item=>item.url.endsWith('/delete')).length,1);
    installed=false;pending.resolve(response({status:'ok'}));await first;await tick();
    assert.equal(f.list.children.length,0);assert.equal(f.location.href,'https://relay.invalid/winmng/id/web/module_store');assert.match(f.nodes.get('drawer-module-status').textContent,/Install modules/);
});
test('failed uninstall remains visible, displays API error and restores controls',async()=>{
    const f=fixture(async url=>url.endsWith('/delete')?response({error:'Module is busy'},409):response({modules:[{id:'qemu',name:'QEMU'}]}));await tick();
    const row=f.list.children[0];await row.children[2].emit('click');assert.equal(f.list.children.length,1);assert.equal(row.children[2].disabled,false);assert.equal(row.children[0].disabled,false);assert.equal(f.nodes.get('drawer-module-status').textContent,'Module is busy');
});
test('refresh ignores obsolete replies and pagehide aborts pending request',async()=>{
    const first=deferred(),second=deferred();let count=0;
    const f=fixture(()=>++count===1?first.promise:second.promise);const refresh=f.window.WinMNGNavigation.refreshModules();
    assert.equal(f.requests[0].init.signal.aborted,true);second.resolve(response({modules:[{id:'latest',name:'Latest'}]}));await refresh;
    first.resolve(response({modules:[{id:'old',name:'Old'}]}));await tick();assert.equal(f.list.children[0].dataset.moduleId,'latest');
    const last=f.window.WinMNGNavigation.refreshModules();f.events.get('pagehide')();assert.equal(f.requests.at(-1).init.signal.aborted,true);await last;assert.equal(f.timers.size,0);
});
test('module label and version refresh keeps saved ID order, including Unicode rename',async()=>{
    let renamed=false;
    const f=fixture(async()=>response({modules:[{id:'one',name:renamed?'Đổi tên 😀':'One',version:renamed?'2':'1'},{id:'two',name:'Two'}]}));await tick();
    f.list.children[1].children[0].emit('keydown',{key:'Home'});renamed=true;await f.window.WinMNGNavigation.refreshModules();
    assert.deepEqual(f.list.children.map(row=>row.dataset.moduleId),['two','one']);assert.match(f.list.children[1].textContent,/Đổi tên 😀2/);
});
test('browser history restoration refreshes drawer modules and enables later refreshes',async()=>{
    let version='1.0';
    const f=fixture(async()=>response({modules:[{id:'qemu',name:'QEMU',version}]}));await tick();
    assert.match(f.list.textContent,/1\.0/);f.events.get('pagehide')();version='2.0';
    f.events.get('pageshow')({persisted:true});await tick();
    assert.match(f.list.textContent,/2\.0/);assert.equal(f.nodes.get('drawer-module-refresh').disabled,false);
    version='3.0';await f.window.WinMNGNavigation.refreshModules();assert.match(f.list.textContent,/3\.0/);
});
test('leaving the page aborts an uninstall request and cannot trigger navigation after it completes',async()=>{
    const mutation=deferred();
    const f=fixture(async url=>url.endsWith('/delete')?mutation.promise:response({modules:[{id:'qemu',name:'QEMU'}]}),{current:'/app_modules/qemu'});await tick();
    const remove=f.list.children[0].children[2],pending=remove.emit('click'),signal=f.requests.at(-1).init.signal;
    f.events.get('pagehide')();assert.equal(signal.aborted,true);mutation.resolve(response({status:'ok'}));await pending;
    assert.equal(f.location.href,'https://relay.invalid/app_modules/qemu');assert.equal(f.timers.size,0);
});
test('uninstall failure restores replacement controls after a concurrent list refresh',async()=>{
    const mutation=deferred();
    const f=fixture(async url=>url.endsWith('/delete')?mutation.promise:response({modules:[{id:'qemu',name:'QEMU'}]}));await tick();
    const old=f.list.children[0],pending=old.children[2].emit('click');await f.window.WinMNGNavigation.refreshModules();const current=f.list.children[0];
    assert.notEqual(current,old);assert.equal(current.children[2].disabled,true);
    mutation.resolve(response({error:'Module is busy'},409));await pending;
    assert.equal(current.children[0].disabled,false);assert.equal(current.children[2].disabled,false);assert.equal(f.nodes.get('drawer-module-status').textContent,'Module is busy');
});
