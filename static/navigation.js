(function () {
    'use strict';
    window.WinMNGSettings?.registerTranslations({ vi: {
        'nav.close': 'Đóng menu'
    } });
    const links = Array.from(document.querySelectorAll('.drawer-links a'));
    const current = location.pathname.replace(/\/+$/, '') || '/';
    // Resolve the rendered link so a relay's /winmng/ID/web prefix also works.
    for (const link of links) {
        const target = new URL(link.href, location.href).pathname.replace(/\/+$/, '') || '/';
        const matches = current === target ||
            (target.endsWith('/app_modules') && current.startsWith(target + '/'));
        if (matches) {
            link.setAttribute('aria-current', 'page');
        }
    }
    document.addEventListener('keydown', event => {
        const drawer = document.getElementById('side-drawer');
        if (!drawer?.classList.contains('open')) return;
        if (event.key === 'Escape') {
            event.preventDefault();
            window.toggleDrawer();
        } else if (event.key === 'Tab') {
            const items = Array.from(drawer.querySelectorAll('button, a[href]'));
            const first = items[0], last = items[items.length - 1];
            if (event.shiftKey && document.activeElement === first) {
                event.preventDefault(); last?.focus();
            } else if (!event.shiftKey && document.activeElement === last) {
                event.preventDefault(); first?.focus();
            }
        }
    });
})();
