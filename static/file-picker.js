(function () {
    'use strict';
    if (window.WinMNGFiles) return;
    const scriptURL = document.currentScript?.src;
    const assetRoot = scriptURL ? new URL('.', scriptURL) : new URL('static/', location.href);
    const words = {
        'Choose a server path': 'Chọn đường dẫn trên máy chủ', 'Server path': 'Đường dẫn trên máy chủ',
        'Go': 'Mở', 'Up': 'Lên', 'Drives': 'Ổ đĩa', 'Create file': 'Tạo file',
        'Create folder': 'Tạo thư mục', 'Rename': 'Đổi tên', 'Upload': 'Tải lên',
        'Previous': 'Trước', 'Next': 'Tiếp', 'Select': 'Chọn', 'Cancel': 'Hủy',
        'Name': 'Tên', 'Save': 'Lưu', 'Loading...': 'Đang tải...',
        'No selection': 'Chưa chọn', 'This folder is empty.': 'Thư mục trống.',
        'Choose a drive or enter a server path.': 'Chọn ổ đĩa hoặc nhập đường dẫn máy chủ.',
        'Upload at most 128 files at a time.': 'Mỗi lượt tải lên tối đa 128 file.',
        'Request failed or timed out.': 'Yêu cầu thất bại hoặc hết thời gian.'
    };
    let active = null;
    function text(value) {
        return window.WinMNGSettings?.get().language === 'vi' ? (words[value] || value) : value;
    }
    function join(base, child) {
        const sep = base.startsWith('/') ? '/' : '\\';
        return base.endsWith(sep) ? base + child : base + sep + child;
    }
    function parent(path) {
        if (path.startsWith('/')) {
            const clean = path.replace(/\/+$/, '') || '/';
            return clean === '/' ? '' : clean.slice(0, clean.lastIndexOf('/')) || '/';
        }
        const clean = path.replace(/\//g, '\\').replace(/\\+$/, '');
        if (/^[A-Za-z]:$/.test(clean) || (clean.startsWith('\\\\') && clean.split('\\').filter(Boolean).length <= 2)) return '';
        const index = clean.lastIndexOf('\\');
        if (index < 0) return '';
        const result = clean.slice(0, index);
        return /^[A-Za-z]:$/.test(result) ? result + '\\' : result;
    }
    function name(path) {
        return path.split(path.startsWith('/') ? '/' : '\\').filter(Boolean).at(-1) || path;
    }
    function element(tag, id, label) {
        const node = document.createElement(tag);
        if (id) node.id = id;
        if (label) { node.textContent = text(label); node.dataset.pickerLabel = label; }
        return node;
    }
    function button(id, label, action) {
        const node = element('button', id, label);
        node.type = 'button'; node.addEventListener('click', action); return node;
    }
    async function pick(options = {}) {
        // Same-origin module frames use the containing tab's modal and focus scope.
        let host = null;
        try { if (window.parent !== window && window.parent.location.origin === location.origin) host = window.parent.WinMNGFiles; }
        catch (_) { /* Cross-origin frames keep their own dialog. */ }
        if (host) {
            const controller = new AbortController(), abort = () => controller.abort();
            window.addEventListener('pagehide', abort, { once: true });
            options.signal?.addEventListener('abort', abort, { once: true });
            if (options.signal?.aborted) controller.abort();
            try { return await host.pick({ ...options, signal: controller.signal }); }
            finally {
                window.removeEventListener('pagehide', abort);
                options.signal?.removeEventListener('abort', abort);
            }
        }
        const mode = options.mode || 'any';
        if (!['file', 'directory', 'any'].includes(mode)) throw new TypeError('Invalid file picker mode');
        if (options.path != null && (typeof options.path !== 'string' || options.path.length > 32768)) throw new TypeError('Invalid initial directory');
        if (active) throw new Error('A file picker is already open');
        if (options.signal?.aborted) return null;
        if (!document.getElementById('wm-file-picker-css')) {
            const css = element('link', 'wm-file-picker-css'); css.rel = 'stylesheet';
            css.href = new URL('file-picker.css', assetRoot).href; document.head.append(css);
        }
        return new Promise(resolve => {
            const session = { controllers: new Set() }; active = session;
            const opener = document.activeElement;
            let current = '', loaded = false, items = [], page = 0, selection = null;
            let generation = 0, listing = null, busy = false;
            const dialog = element('dialog', 'wm-file-picker');
            dialog.setAttribute('aria-labelledby', 'wm-picker-title');
            const content = element('div', 'wm-picker-content'); dialog.append(content);
            content.append(element('h2', 'wm-picker-title', 'Choose a server path'));
            const toolbar = element('form', 'wm-picker-navigation');
            const pathInput = element('input', 'wm-picker-path'); pathInput.type = 'text';
            pathInput.autocomplete = 'off'; pathInput.spellcheck = false; pathInput.maxLength = 32768;
            pathInput.setAttribute('aria-label', text('Server path')); pathInput.placeholder = text('Server path');
            const go = button('wm-picker-go', 'Go', () => navigate(pathInput.value));
            const up = button('wm-picker-up', 'Up', () => navigate(parent(current)));
            const drives = button('wm-picker-drives', 'Drives', () => navigate(''));
            toolbar.append(pathInput, go, up, drives);
            toolbar.addEventListener('submit', event => { event.preventDefault(); if (!busy) navigate(pathInput.value); });
            content.append(toolbar);
            // A read-only picker has no write controls or mutation handlers.
            const editor = options.readOnly === true ? null : createEditor();
            const status = element('p', 'wm-picker-status'); status.setAttribute('role', 'status'); status.setAttribute('aria-live', 'polite'); content.append(status);
            const list = element('div', 'wm-picker-list'); list.setAttribute('aria-label', text('Server path')); content.append(list);
            const pager = element('div', 'wm-picker-pagination');
            const previous = button('wm-picker-prev', 'Previous', () => { page--; render(); });
            const pageLabel = element('span', 'wm-picker-page');
            const next = button('wm-picker-next', 'Next', () => { page++; render(); });
            pager.append(previous, pageLabel, next); content.append(pager);
            const selected = element('p', 'wm-picker-selection'); selected.setAttribute('aria-live', 'polite'); dialog.append(selected);
            const footer = element('div', 'wm-picker-footer');
            const cancel = button('wm-picker-cancel', 'Cancel', () => finish(null));
            const select = button('wm-picker-select', 'Select', confirm);
            footer.append(cancel, select); dialog.append(footer); document.body.append(dialog);
            function live() { return active === session; }
            function finish(value) {
                if (!live()) return;
                active = null; for (const controller of session.controllers) controller.abort();
                window.removeEventListener('pagehide', abort); options.signal?.removeEventListener('abort', abort);
                window.removeEventListener('resize', viewport); window.visualViewport?.removeEventListener('resize', viewport);
                window.visualViewport?.removeEventListener('scroll', viewport); window.removeEventListener('winmng:settings', translate);
                dialog.close(); dialog.remove();
                if (opener?.isConnected) opener.focus({ preventScroll: true });
                resolve(value);
            }
            function abort() { finish(null); }
            function viewport() {
                const view = window.visualViewport;
                const width = Math.max(1, (view?.width || window.innerWidth) - 24);
                const height = Math.max(1, (view?.height || window.innerHeight) - 24);
                const actualWidth = Math.min(760, width), actualHeight = Math.min(680, height);
                dialog.style.width = actualWidth + 'px'; dialog.style.height = actualHeight + 'px';
                dialog.style.left = ((view?.offsetLeft || 0) + 12 + (width - actualWidth) / 2) + 'px';
                dialog.style.top = ((view?.offsetTop || 0) + 12 + (height - actualHeight) / 2) + 'px';
            }
            function translate() {
                for (const node of dialog.querySelectorAll('[data-picker-label]')) node.textContent = text(node.dataset.pickerLabel);
                pathInput.setAttribute('aria-label', text('Server path')); pathInput.placeholder = text('Server path'); update();
            }
            function update() {
                selected.textContent = text('Select') + ': ' + (selection ? selection.name : text('No selection'));
                selected.title = selection?.path || '';
                select.disabled = busy || !loaded || !selection;
                for (const node of [go, drives, pathInput]) node.disabled = busy;
                up.disabled = busy || !current;
                editor?.update();
                previous.disabled = busy || page <= 0; next.disabled = busy || (page + 1) * 100 >= items.length;
                for (const node of list.children) {
                    node.disabled = busy || (node.dataset.directory !== 'true' && mode === 'directory');
                    node.setAttribute('aria-pressed', String(!!selection && node.dataset.path === selection.path));
                }
                dialog.setAttribute('aria-busy', String(busy));
            }
            function render() {
                list.replaceChildren();
                for (const item of items.slice(page * 100, (page + 1) * 100)) {
                    const path = item.path || join(current, item.name);
                    const row = element('button'); row.type = 'button'; row.className = 'wm-picker-row';
                    row.textContent = (item.is_dir ? '📁 ' : '📄 ') + item.name;
                    row.dataset.path = path; row.dataset.directory = String(!!item.is_dir);
                    row.addEventListener('click', () => {
                        if (busy) return;
                        editor?.reset();
                        if (item.is_dir) navigate(path);
                        else if (mode !== 'directory') { selection = { path, name: item.name, isDirectory: false }; update(); }
                    });
                    list.append(row);
                }
                pageLabel.textContent = items.length ? (page + 1) + ' / ' + Math.ceil(items.length / 100) : '0 / 0';
                if (!items.length && loaded) status.textContent = text('This folder is empty.');
                update();
            }
            async function request(url, payload, timeout = 30000, controller = new AbortController()) {
                session.controllers.add(controller);
                const timer = setTimeout(() => controller.abort(), timeout);
                try {
                    const form = payload instanceof FormData;
                    const response = await window.fetch(url, {
                        method: payload === undefined ? 'GET' : 'POST', credentials: 'same-origin', signal: controller.signal,
                        ...(payload === undefined ? {} : { body: form ? payload : JSON.stringify(payload), ...(form ? {} : { headers: { 'content-type': 'application/json' } }) })
                    });
                    const data = await response.json();
                    if (!response.ok || data.error) throw new Error(data.error || 'HTTP ' + response.status);
                    return data;
                } finally { clearTimeout(timer); session.controllers.delete(controller); }
            }
            function failure(error) {
                status.textContent = error.name === 'AbortError' ? text('Request failed or timed out.') : error.message;
                status.dataset.error = 'true';
            }
            async function navigate(path, fromMutation = false) {
                if (!live() || (busy && !fromMutation)) return;
                const id = ++generation; listing?.abort(); listing = new AbortController();
                selection = null; loaded = false; items = []; page = 0; editor?.reset();
                status.textContent = text('Loading...'); delete status.dataset.error; render();
                try {
                    const data = path ? await request('/api/files/list', { path }, 30000, listing) : await request('/api/files/drives', undefined, 30000, listing);
                    if (!live() || id !== generation) return;
                    current = path ? data.path : ''; pathInput.value = current;
                    items = path ? (data.items || []).filter(item => item.is_dir || item.is_file) : (data.drives || []).map(drive => ({ name: drive.name, path: drive.path, is_dir: true }));
                    loaded = true;
                    selection = current && mode !== 'file' ? { path: current, name: name(current), isDirectory: true } : null;
                    status.textContent = current ? '' : text('Choose a drive or enter a server path.'); render();
                } catch (error) { if (live() && id === generation) { failure(error); update(); } }
            }
            async function withBusy(work) {
                if (!live() || busy) return;
                busy = true; status.textContent = text('Loading...'); delete status.dataset.error; update();
                try { await work(); }
                catch (error) { if (live()) failure(error); }
                finally { if (live()) { busy = false; update(); } }
            }
            function createEditor() {
                let editKind = null, editTarget = null;
                const actions = element('div', 'wm-picker-actions');
                const createFile = button('wm-picker-create-file', 'Create file', () => edit('file'));
                const createDirectory = button('wm-picker-create-directory', 'Create folder', () => edit('directory'));
                const rename = button('wm-picker-rename', 'Rename', () => edit('rename'));
                const upload = button('wm-picker-upload', 'Upload', () => uploadInput.click());
                const uploadInput = element('input', 'wm-picker-upload-input'); uploadInput.type = 'file'; uploadInput.multiple = true; uploadInput.hidden = true;
                actions.append(createFile, createDirectory, rename, upload, uploadInput); content.append(actions);
                const nameForm = element('form', 'wm-picker-name-form'); nameForm.hidden = true;
                const nameLabel = element('label', null, 'Name'); nameLabel.htmlFor = 'wm-picker-name';
                const nameInput = element('input', 'wm-picker-name'); nameInput.required = true; nameInput.autocomplete = 'off'; nameInput.maxLength = 255;
                const nameSubmit = element('button', 'wm-picker-name-submit', 'Save'); nameSubmit.type = 'submit';
                const nameCancel = button('wm-picker-name-cancel', 'Cancel', cancelEdit);
                nameForm.append(nameLabel, nameInput, nameSubmit, nameCancel); content.append(nameForm);
                function edit(kind) {
                    if (busy || !loaded || !current) return;
                    editKind = kind; editTarget = selection; nameForm.hidden = false;
                    nameInput.value = kind === 'rename' ? selection.name : '';
                    nameInput.focus({ preventScroll: true }); nameInput.select();
                }
                function reset() { nameForm.hidden = true; editKind = null; editTarget = null; }
                function cancelEdit() {
                    if (nameForm.hidden) return false;
                    reset(); pathInput.focus({ preventScroll: true }); return true;
                }
                nameForm.addEventListener('submit', event => {
                    event.preventDefault(); if (busy || !editKind || !nameInput.value) return;
                    const kind = editKind, value = nameInput.value, target = editTarget, directory = current;
                    withBusy(async () => {
                        const data = kind === 'rename'
                            ? await request('/api/files/rename', { old_path: target.path, new_name: value })
                            : await request('/api/files/create', { path: directory, name: value, kind });
                        if (!live()) return;
                        reset();
                        const targetPath = data.new_path || data.path;
                        await navigate(kind === 'directory' || (kind === 'rename' && target.isDirectory) ? targetPath : directory, true);
                        if (live() && loaded && kind !== 'directory' && !(kind === 'rename' && target.isDirectory) && mode !== 'directory') {
                            selection = { path: targetPath, name: name(targetPath), isDirectory: false }; update();
                        }
                    });
                });
                uploadInput.addEventListener('change', () => {
                    const files = Array.from(uploadInput.files || []); uploadInput.value = '';
                    if (!files.length || busy || !loaded || !current) return;
                    if (files.length > 128) { status.textContent = text('Upload at most 128 files at a time.'); return; }
                    const directory = current;
                    withBusy(async () => {
                        for (const file of files) {
                            if (!live()) return;
                            const form = new FormData(); form.append('path', directory); form.append('files', file);
                            await request('/api/files/upload', form, 600000);
                        }
                        if (!live()) return;
                        await navigate(directory, true);
                    });
                });
                return {
                    reset, cancel: cancelEdit,
                    update() {
                        for (const node of [createFile, createDirectory, upload]) node.disabled = busy || !loaded || !current;
                        rename.disabled = busy || !loaded || !selection || !parent(selection.path);
                        for (const node of [nameInput, nameSubmit, nameCancel]) node.disabled = busy;
                    }
                };
            }
            async function confirm() {
                if (!selection || !loaded || busy) return;
                const chosen = selection;
                await withBusy(async () => {
                    const result = await request('/api/files/pick', { path: chosen.path, mode });
                    if (live()) finish(result);
                });
            }
            let composing = false;
            dialog.addEventListener('compositionstart', () => { composing = true; });
            dialog.addEventListener('compositionend', () => { composing = false; });
            dialog.addEventListener('cancel', event => { event.preventDefault(); if (!composing) finish(null); });
            dialog.addEventListener('keydown', event => {
                event.stopPropagation();
                if (event.key === 'Escape' && !composing && !event.isComposing && event.keyCode !== 229) {
                    event.preventDefault();
                    if (busy || !editor?.cancel()) finish(null);
                }
            });
            window.addEventListener('pagehide', abort, { once: true }); options.signal?.addEventListener('abort', abort, { once: true });
            window.addEventListener('resize', viewport); window.visualViewport?.addEventListener('resize', viewport);
            window.visualViewport?.addEventListener('scroll', viewport); window.addEventListener('winmng:settings', translate);
            viewport(); dialog.showModal(); pathInput.focus({ preventScroll: true }); navigate(options.path || '');
        });
    }
    window.WinMNGFiles = Object.freeze({ pick });
})();
