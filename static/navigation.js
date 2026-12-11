(function () {
    'use strict';
    window.WinMNGSettings?.registerTranslations({ vi: {
        'nav.close': 'Đóng menu',
        'nav.closeDialog': 'Đóng',
        'nav.skip': 'Chuyển tới nội dung',
        'nav.workspace': 'Không gian làm việc',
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
            const items = Array.from(dialog.querySelectorAll('button, a[href]'));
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
