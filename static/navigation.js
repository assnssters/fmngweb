(function () {
    'use strict';
    window.WinMNGSettings?.registerTranslations({ vi: {
        'nav.close': 'Đóng menu',
        'nav.closeDialog': 'Đóng',
        'nav.skip': 'Chuyển tới nội dung',
        'nav.workspace': 'Không gian làm việc',
        'nav.builtinTabs': 'Tab mặc định',
        'nav.moduleTabs': 'Tab module',
        'nav.refreshModules': 'Tải lại module',
        'nav.resizeMenu': 'Đổi độ rộng menu',
        'nav.moveModule': 'Kéo để sắp xếp; dùng phím lên/xuống để di chuyển',
        'nav.uninstall': 'Gỡ cài đặt',
        'nav.noModules': 'Cài module từ Module Store để thêm tab.',
        'nav.uninstallConfirm': 'Gỡ module này và xoá các file của module?',
        'nav.moduleFailed': 'Không tải được module. Hãy thử tải lại.',
        'nav.appearanceHint': 'Chọn giao diện phù hợp với bạn.'
    } });
    let appearanceFocus = null;
    window.toggleDrawer = function () {
        const drawer = document.getElementById('side-drawer');
        const overlay = document.getElementById('drawer-overlay');
        const button = document.getElementById('drawer-toggle');
        if (!drawer || !overlay || !button) return;
        const open = !drawer.classList.contains('open');
        drawer.classList.toggle('open', open);
        overlay.classList.toggle('show', open);
        drawer.inert = !open;
        drawer.setAttribute('aria-hidden', String(!open));
        button.setAttribute('aria-expanded', String(open));
        if (open) drawer.querySelector('.close-btn')?.focus({ preventScroll: true });
        else button.focus({ preventScroll: true });
    };
    window.toggleSettingsModal = function () {
        const modal = document.getElementById('settings-modal');
        if (!modal) return;
        const open = modal.style.display !== 'block';
        if (open) appearanceFocus = document.activeElement;
        modal.style.display = open ? 'block' : 'none';
        modal.setAttribute('aria-hidden', String(!open));
        if (open) modal.querySelector('.close-btn')?.focus({ preventScroll: true });
        else appearanceFocus?.focus({ preventScroll: true });
    };
    window.toggleTheme = function () {
        const dark = document.documentElement.classList.contains('dark-theme');
        window.WinMNGSettings?.setTheme(dark ? 'light' : 'dark');
    };
    document.getElementById('settings-modal')?.addEventListener('click', event => {
        if (event.target === event.currentTarget) window.toggleSettingsModal();
    });
    const links = Array.from(document.querySelectorAll('.drawer-links a'));
    const current = location.pathname.replace(/\/+$/, '') || '/';
    // Resolve the rendered link so a relay's /winmng/ID/web prefix also works.
    for (const link of links) {
        const target = new URL(link.href, location.href).pathname.replace(/\/+$/, '') || '/';
        const matches = current === target ||
            (link.dataset.sectionPath !== '/' && current.startsWith(target + '/'));
        if (matches) {
            link.setAttribute('aria-current', 'page');
        }
    }
    const text = (key, fallback) => window.WinMNGSettings?.t(key, fallback) || fallback;
    const drawer = document.getElementById('side-drawer');
    const resize = document.getElementById('drawer-resize');
    const moduleList = document.getElementById('drawer-module-links');
    // Keep each relay client's layout separate from the relay and other clients.
    const storeLink = links.find(link => link.dataset.section === 'modules' || ['/app_modules','/module_store'].includes(link.dataset.sectionPath));
    const storeBase = storeLink?.href;
    const moduleBase = storeBase ? storeBase.replace(/\/(?:app_modules|module_store)\/?$/, '/app_modules') : '/app_modules';
    const storageKey = 'winmng.drawer.' + (storeBase ? new URL(storeBase, location.href).pathname : location.pathname);
    const read = suffix => { try { return JSON.parse(localStorage.getItem(storageKey + suffix)); } catch (_) { return null; } };
    const write = (suffix, value) => { try { localStorage.setItem(storageKey + suffix, JSON.stringify(value)); } catch (_) {} };
    if (drawer && resize) {
        let preferred = Number(read('.width')) || 360, pointer = null;
        const maximum = () => Math.max(1, Math.min(640, (window.innerWidth || 1024) * .94));
        const minimum = () => Math.min(240, maximum());
        function width(value, save = false) {
            const next = Math.round(Math.min(maximum(), Math.max(minimum(), value)));
            drawer.style.setProperty('--drawer-width', next + 'px');
            resize.setAttribute('aria-valuemin', String(Math.round(minimum())));
            resize.setAttribute('aria-valuemax', String(Math.round(maximum())));
            resize.setAttribute('aria-valuenow', String(next));
            if (save) { preferred = next; write('.width', next); }
        }
        resize.addEventListener('pointerdown', event => {
            if (!event.isPrimary || (event.pointerType === 'mouse' && event.button !== 0)) return;
            event.preventDefault(); pointer = event.pointerId; resize.setPointerCapture(pointer);
            drawer.classList.toggle('resizing', true); width(event.clientX, true);
        });
        resize.addEventListener('pointermove', event => { if (event.pointerId === pointer) { event.preventDefault(); width(event.clientX, true); } });
        const finish = event => { if (event.pointerId === pointer) { pointer = null; drawer.classList.toggle('resizing', false); } };
        resize.addEventListener('pointerup', finish); resize.addEventListener('pointercancel', finish); resize.addEventListener('lostpointercapture', finish);
        resize.addEventListener('keydown', event => {
            if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
            event.preventDefault(); const current = Number(resize.getAttribute('aria-valuenow'));
            width(event.key === 'Home' ? minimum() : event.key === 'End' ? maximum() : current + (event.key === 'ArrowRight' ? 20 : -20), true);
        });
        window.addEventListener?.('resize', () => width(preferred));
        width(preferred);
    }
    if (moduleList && typeof window.fetch === 'function') {
        let items = [], controller = null, closed = false, dragging = null;
        const busy = new Set(), mutations = new Set();
        const status = document.getElementById('drawer-module-status');
        const refreshButton = document.getElementById('drawer-module-refresh');
        function notice(message, error = false) { if (status) { status.textContent = message; status.dataset.error = String(error); } }
        function order() { write('.order', Array.from(moduleList.children, row => row.dataset.moduleId)); }
        function move(row, target) {
            if (!target || row === target || target.parentElement !== moduleList) return;
            const rows = Array.from(moduleList.children);
            moduleList.insertBefore(row, rows.indexOf(row) < rows.indexOf(target) ? target.nextSibling : target);
            order();
        }
        function renderModules() {
            const stored = read('.order'), ids = Array.isArray(stored) ? stored.filter(id => typeof id === 'string').slice(0, 64) : [];
            const ranked = new Map(ids.map((id, i) => [id, i]));
            items.sort((a, b) => (ranked.get(a.id) ?? 64) - (ranked.get(b.id) ?? 64));
            const fragment = document.createDocumentFragment();
            for (const item of items) {
                const row = document.createElement('li'); row.dataset.moduleId = item.id;
                const grip = document.createElement('button'); grip.type = 'button'; grip.className = 'drawer-module-grip'; grip.textContent = '⠿';
                grip.setAttribute('aria-label', text('nav.moveModule', 'Drag to reorder; use Up/Down to move') + ': ' + item.name);
                grip.disabled = busy.has(item.id);
                grip.addEventListener('keydown', event => {
                    if (!['ArrowUp','ArrowDown','Home','End'].includes(event.key)) return;
                    event.preventDefault(); const rows = Array.from(moduleList.children), index = rows.indexOf(row);
                    const target = event.key === 'Home' ? rows[0] : event.key === 'End' ? rows.at(-1) : rows[index + (event.key === 'ArrowDown' ? 1 : -1)];
                    move(row, target); grip.focus({preventScroll:true});
                });
                grip.addEventListener('pointerdown', event => {
                    if (!event.isPrimary || (event.pointerType === 'mouse' && event.button !== 0)) return;
                    event.preventDefault(); dragging = {row, pointer:event.pointerId}; row.dataset.moving = 'true'; grip.setPointerCapture(event.pointerId);
                });
                grip.addEventListener('pointermove', event => {
                    if (!dragging || dragging.pointer !== event.pointerId || dragging.row !== row) return;
                    event.preventDefault(); move(row, document.elementFromPoint(event.clientX, event.clientY)?.closest('[data-module-id]'));
                });
                const end = event => { if (dragging?.pointer === event.pointerId) { row.dataset.moving = 'false'; dragging = null; } };
                grip.addEventListener('pointerup', end); grip.addEventListener('pointercancel', end); grip.addEventListener('lostpointercapture', end);
                const link = document.createElement('a'); link.href = (moduleBase || '/app_modules').replace(/\/$/, '') + '/' + encodeURIComponent(item.id);
                const icon = document.createElement('i'); icon.className = 'fas fa-puzzle-piece'; icon.setAttribute('aria-hidden','true');
                const label = document.createElement('span'); label.className = 'drawer-module-label'; label.textContent = item.name;
                const version = document.createElement('span'); version.className = 'drawer-module-version'; version.textContent = item.version; label.append(version); link.append(icon,label);
                if (new URL(link.href, location.href).pathname.replace(/\/+$/, '') === current) link.setAttribute('aria-current','page');
                const remove = document.createElement('button'); remove.type = 'button'; remove.className = 'drawer-module-remove'; remove.textContent = '×';
                remove.setAttribute('aria-label', text('nav.uninstall','Uninstall') + ': ' + item.name); remove.disabled = busy.has(item.id);
                remove.addEventListener('click', async () => {
                    if (busy.has(item.id) || !window.confirm(text('nav.uninstallConfirm','Uninstall this module and delete its files?') + '\n' + item.name)) return;
                    busy.add(item.id); remove.disabled = true; grip.disabled = true;
                    const abort = new AbortController(), timer = setTimeout(() => abort.abort(), 20000); mutations.add(abort);
                    try {
                        const response = await window.fetch('/api/modules/delete',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({id:item.id}),signal:abort.signal});
                        const data = await response.json().catch(() => ({})); if (!response.ok || data.error) throw new Error(data.error || 'HTTP ' + response.status);
                        if (closed) return;
                        window.dispatchEvent(new CustomEvent('winmng:modules-changed'));
                        if (link.getAttribute('aria-current') === 'page') location.href = storeBase || '/module_store';
                    } catch (error) { if (!closed) notice(String(error.message || error), true); }
                    finally {
                        clearTimeout(timer); mutations.delete(abort); busy.delete(item.id); remove.disabled = false; grip.disabled = false;
                        // A manual/event refresh may have replaced these controls while
                        // the uninstall was waiting. Restore the current row as well.
                        for (const currentRow of moduleList.children) if (currentRow.dataset.moduleId === item.id) {
                            currentRow.children[0].disabled = false; currentRow.children[2].disabled = false;
                        }
                    }
                });
                row.append(grip, link, remove); fragment.append(row);
            }
            moduleList.replaceChildren(fragment);
            notice(items.length ? '' : text('nav.noModules','Install modules from Module Store to add tabs.'));
        }
        async function refreshModules() {
            if (closed) return; controller?.abort(); const request = new AbortController(); controller = request;
            if (refreshButton) refreshButton.disabled = true;
            const timer = setTimeout(() => request.abort(), 20000);
            try {
                const response = await window.fetch('/api/modules/list',{signal:request.signal,cache:'no-store'}), data = await response.json();
                if (!response.ok || data.error) throw new Error(data.error || 'HTTP ' + response.status);
                if (closed || controller !== request) return;
                items = (Array.isArray(data.modules) ? data.modules : []).slice(0,64).filter(item => item && typeof item.id === 'string' && !item.id.startsWith('.') && /^[a-zA-Z0-9_.-]{1,120}$/.test(item.id)).map(item => ({id:item.id,name:String(item.name || item.id),version:String(item.version || '')}));
                renderModules();
            } catch (_) { if (!closed && controller === request) notice(text('nav.moduleFailed','Could not load modules. Try Refresh modules.'), true); }
            finally { clearTimeout(timer); if (controller === request) { controller = null; if (refreshButton) refreshButton.disabled = false; } }
        }
        refreshButton?.addEventListener('click', refreshModules);
        window.addEventListener?.('winmng:modules-changed', refreshModules);
        window.addEventListener?.('pagehide', () => { closed = true; controller?.abort(); for (const mutation of mutations) mutation.abort(); });
        window.addEventListener?.('pageshow', event => { if (event.persisted) { closed = false; refreshModules(); } });
        window.WinMNGNavigation = {refreshModules}; refreshModules();
    }
    document.addEventListener('keydown', event => {
        const drawer = document.getElementById('side-drawer');
        const appearance = document.getElementById('settings-modal');
        const dialog = appearance?.style.display === 'block' ? appearance : drawer?.classList.contains('open') ? drawer : null;
        if (!dialog) return;
        if (event.key === 'Escape') {
            event.preventDefault();
            if (dialog === appearance) window.toggleSettingsModal();
            else window.toggleDrawer();
        } else if (event.key === 'Tab') {
            const items = Array.from(dialog.querySelectorAll('button:not(:disabled), a[href], [tabindex="0"]'));
            const first = items[0], last = items[items.length - 1];
            if (!items.length) { event.preventDefault(); return; }
            if (event.shiftKey && (document.activeElement === first || !dialog.contains(document.activeElement))) {
                event.preventDefault(); last?.focus();
            } else if (!event.shiftKey && (document.activeElement === last || !dialog.contains(document.activeElement))) {
                event.preventDefault(); first?.focus();
            }
        }
    });
})();
