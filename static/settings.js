(function () {
    'use strict';
    const STORAGE_KEY = 'winmng.settings';
    const REMOTE_KEY = 'winmng.remoteDesktop';
    const defaults = Object.freeze({
        language: 'en', terminalFontSize: 14, terminalScrollback: 2000, terminalTouchMouse: true
    });
    const remoteDefaults = Object.freeze({
        default_xstartup: 'xterm', fps: 25, quality: 70, scale: 0.7, allow_input: false
    });
    const listeners = new Set();
    const originalText = new WeakMap();
    const originalAttributes = new WeakMap();
    const translations = {
        en: Object.create(null),
        vi: Object.assign(Object.create(null), {
            'nav.monitor': 'Quản lý tác vụ', 'nav.console': 'Terminal', 'nav.files': 'Quản lý file',
            'nav.desktop': 'Điều khiển từ xa', 'nav.modules': 'Module ứng dụng', 'nav.settings': 'Cài đặt',
            'nav.logout': 'Đăng xuất', 'settings.description': 'Tùy chọn được lưu trong trình duyệt này và áp dụng ngay.',
            'settings.interface': 'Giao diện', 'settings.language': 'Ngôn ngữ', 'settings.appearance': 'Chủ đề',
            'settings.light': 'Sáng', 'settings.dark': 'Tối', 'settings.toggleTheme': 'Chuyển sáng / tối',
            'settings.all': 'Tất cả cài đặt', 'settings.terminal': 'Terminal', 'settings.fontSize': 'Cỡ chữ',
            'settings.scrollback': 'Số dòng lịch sử', 'settings.scrollbackHint': 'Giữ từ 0 đến 10.000 dòng cho mỗi tab terminal.',
            'settings.touchMouse': 'Điều khiển cảm ứng ứng dụng terminal',
            'settings.touchMouseHint': 'Gửi chạm và vuốt tới ứng dụng bật chuột, như htop. Các trường hợp khác cuộn terminal bình thường.',
            'settings.reset': 'Đặt lại tùy chọn', 'settings.saved': 'Đã lưu tùy chọn.',
            'settings.remoteDesktop': 'Điều khiển màn hình từ xa', 'settings.captureBackend': 'Bộ capture',
            'settings.fps': 'Khung hình / giây',
            'settings.quality': 'Chất lượng JPEG', 'settings.scale': 'Tỷ lệ màn hình',
            'settings.allowInput': 'Cho phép bàn phím và chuột từ xa',
            'settings.remoteHint': 'Đặt lệnh khởi động mặc định tại đây. Tạo phiên X11 hoặc Wayland trong Cài đặt ngay trong tab Điều khiển từ xa.',
            'settings.defaultXstartup': 'Lệnh xstartup mặc định',
            'settings.xstartupHint': 'Chạy trong phiên màn hình mới tạo; được lưu vào config.json của máy này.',
            'settings.serverTransport': 'Kết nối HTTP / HTTPS',
            'settings.transportHint': 'Lưu cấu hình máy này. Khởi động lại WinMNG để áp dụng; đường dẫn tương đối nằm trong thư mục dữ liệu.',
            'settings.protocol': 'Giao thức',
            'settings.certificate': 'File chứng chỉ PEM',
            'settings.privateKey': 'File khóa riêng PEM',
            'settings.saveTransport': 'Lưu cấu hình kết nối',
            'settings.restartRequired': 'Đã lưu. Khởi động lại WinMNG để áp dụng cấu hình HTTP / HTTPS.',
            'settings.saveFailed': 'Không lưu được tùy chọn.'
        })
    };

    function read(key) {
        try { return window.localStorage.getItem(key); } catch (_) { return null; }
    }
    function write(key, value) {
        try { window.localStorage.setItem(key, value); } catch (_) { /* Preferences still work for this page. */ }
    }
    function bounded(value, fallback, min, max) {
        if (value === '' || value == null || typeof value === 'boolean') return fallback;
        const number = Number(value);
        return Number.isFinite(number) ? Math.min(max, Math.max(min, Math.round(number))) : fallback;
    }
    function normalize(value) {
        value = value && typeof value === 'object' && !Array.isArray(value) ? value : {};
        return {
            language: value.language === 'vi' ? 'vi' : 'en',
            terminalFontSize: bounded(value.terminalFontSize, defaults.terminalFontSize, 8, 32),
            terminalScrollback: bounded(value.terminalScrollback, defaults.terminalScrollback, 0, 10000),
            terminalTouchMouse: typeof value.terminalTouchMouse === 'boolean' ? value.terminalTouchMouse : defaults.terminalTouchMouse
        };
    }
    function decode(raw) {
        try { return normalize(JSON.parse(raw)); } catch (_) { return { ...defaults }; }
    }
    function normalizeRemote(value) {
        value = value && typeof value === 'object' && !Array.isArray(value) ? value : {};
        const number = (raw, fallback, min, max, integer) => {
            if (raw === '' || raw == null || typeof raw === 'boolean') return fallback;
            const parsed = Number(raw);
            if (!Number.isFinite(parsed)) return fallback;
            const boundedValue = Math.min(max, Math.max(min, parsed));
            return integer ? Math.round(boundedValue) : boundedValue;
        };
        return {
            default_xstartup: typeof value.default_xstartup === 'string' && value.default_xstartup.trim() && !value.default_xstartup.includes('\0') ? value.default_xstartup : remoteDefaults.default_xstartup,
            fps: number(value.fps, remoteDefaults.fps, 1, 60, true),
            quality: number(value.quality, remoteDefaults.quality, 10, 100, true),
            scale: number(value.scale, remoteDefaults.scale, 0.1, 1, false),
            allow_input: typeof value.allow_input === 'boolean' ? value.allow_input : remoteDefaults.allow_input
        };
    }
    function readRemote() {
        try { return normalizeRemote(JSON.parse(read(REMOTE_KEY) || '{}')); } catch (_) { return { ...remoteDefaults }; }
    }
    function writeRemote(value) {
        const remote = normalizeRemote(value);
        write(REMOTE_KEY, JSON.stringify(remote));
        return remote;
    }
    async function loadRemoteDesktop() {
        let remote = readRemote();
        if (typeof window.fetch !== 'function') return remote;
        try {
            const response = await window.fetch('/api/rdp/settings', { credentials: 'same-origin' });
            if (response.ok) remote = writeRemote(await response.json());
        } catch (_) { /* disconnected relay: keep local safe settings */ }
        return remote;
    }
    async function saveRemoteDesktop(value) {
        value = value && typeof value === 'object' && !Array.isArray(value) ? value : {};
        const patch = {};
        Object.keys(remoteDefaults).forEach(key => { if (Object.hasOwn(value, key)) patch[key] = value[key]; });
        if (typeof window.fetch !== 'function') return writeRemote({ ...readRemote(), ...patch });
        const response = await window.fetch('/api/rdp/settings', {
            method: 'PUT', credentials: 'same-origin',
            headers: { 'content-type': 'application/json' }, body: JSON.stringify(patch)
        });
        const data = await response.json();
        if (!response.ok) throw new Error(data.error || t('settings.saveFailed', 'Could not save preferences.'));
        return writeRemote(data);
    }
    async function serverRequest(method, http) {
        if (typeof window.fetch !== 'function') throw new Error(t('settings.saveFailed', 'Could not save preferences.'));
        const options = { method, credentials: 'same-origin' };
        if (http) {
            options.headers = { 'content-type': 'application/json' };
            options.body = JSON.stringify({ http: {
                protocol: http.protocol,
                cert_path: typeof http.cert_path === 'string' && http.cert_path.trim() ? http.cert_path : null,
                key_path: typeof http.key_path === 'string' && http.key_path.trim() ? http.key_path : null
            } });
        }
        const response = await window.fetch('/api/server/settings', options);
        const data = await response.json();
        if (!response.ok) throw new Error(data.error || t('settings.saveFailed', 'Could not save preferences.'));
        return data;
    }
    let settings = decode(read(STORAGE_KEY));
    let theme = read('theme') === 'dark' ? 'dark' : 'light';
    function get() { return { ...settings }; }
    function t(key, fallback) {
        return translations[settings.language][key] ?? translations.en[key] ?? fallback ?? key;
    }
    function translate(root = document) {
        document.documentElement.lang = settings.language;
        const select = selector => {
            const elements = Array.from(root.querySelectorAll(selector));
            if (root.matches?.(selector)) elements.unshift(root);
            return elements;
        };
        select('[data-i18n]').forEach(element => {
            if (!originalText.has(element)) originalText.set(element, element.textContent);
            element.textContent = t(element.getAttribute('data-i18n'), originalText.get(element));
        });
        ['title', 'placeholder', 'aria-label'].forEach(attribute => {
            select(`[data-i18n-${attribute}]`).forEach(element => {
                let originals = originalAttributes.get(element);
                if (!originals) { originals = Object.create(null); originalAttributes.set(element, originals); }
                if (!(attribute in originals)) originals[attribute] = element.getAttribute(attribute) || '';
                element.setAttribute(attribute, t(element.getAttribute(`data-i18n-${attribute}`), originals[attribute]));
            });
        });
    }
    function notify() {
        translate();
        listeners.forEach(listener => listener(get()));
        window.dispatchEvent(new CustomEvent('winmng:settings', { detail: get() }));
    }
    function set(partial) {
        settings = normalize({ ...settings, ...(partial && typeof partial === 'object' ? partial : {}) });
        write(STORAGE_KEY, JSON.stringify(settings));
        notify();
        return get();
    }
    function applyTheme() {
        document.documentElement.classList.toggle('dark-theme', theme === 'dark');
        document.body?.classList.toggle('dark-theme', theme === 'dark');
    }
    function setTheme(value) {
        theme = value === 'dark' ? 'dark' : 'light';
        write('theme', theme);
        applyTheme();
        window.dispatchEvent(new CustomEvent('winmng:theme', { detail: theme }));
    }
    window.WinMNGSettings = Object.freeze({
        get, set, t, translate,
        getRemoteDesktop: readRemote, setRemoteDesktop: writeRemote,
        loadRemoteDesktop, saveRemoteDesktop,
        loadServerSettings: () => serverRequest('GET'),
        saveServerSettings: value => serverRequest('PUT', value),
        getTheme: () => theme,
        setTheme,
        reset: () => set(defaults),
        subscribe(listener) {
            if (typeof listener !== 'function') return () => {};
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        registerTranslations(dictionaries) {
            ['en', 'vi'].forEach(language => {
                const entries = dictionaries?.[language];
                if (!entries || typeof entries !== 'object') return;
                Object.keys(entries).forEach(key => {
                    if (typeof entries[key] === 'string') translations[language][key] = entries[key];
                });
            });
        }
    });
    applyTheme();
    document.documentElement.lang = settings.language;
    document.addEventListener('DOMContentLoaded', () => { applyTheme(); translate(); });
    window.addEventListener('storage', event => {
        if (event.key === STORAGE_KEY || event.key === null) {
            settings = decode(read(STORAGE_KEY));
            notify();
        }
        if (event.key === 'theme' || event.key === null) {
            theme = read('theme') === 'dark' ? 'dark' : 'light';
            applyTheme();
            window.dispatchEvent(new CustomEvent('winmng:theme', { detail: theme }));
        }
    });
})();
