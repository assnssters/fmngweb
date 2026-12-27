const path = require('node:path');
const fs = require('node:fs');

const project = path.resolve(__dirname, '..');
const templates = Object.freeze({
    'index.html': 'src/features/dashboard/index.html',
    'file_manager.html': 'src/features/files/file_manager.html',
    'shell.html': 'src/features/shell/shell.html',
    'monitor.html': 'src/features/monitor/monitor.html',
    'remote_tools.html': 'src/features/monitor/remote_tools.html',
    'app_modules.html': 'src/features/modules/app_modules.html',
    'app_module_detail.html': 'src/features/modules/app_module_detail.html',
    'settings.html': 'src/features/settings/settings.html',
    'document.html': 'src/ui/document.html',
    'base.html': 'src/ui/base.html',
    'public.html': 'src/ui/public.html',
    'login.html': 'src/ui/login.html',
    'error.html': 'src/ui/error.html'
});

function sourcePath(name) {
    const relative = templates[name];
    if (!relative) throw new Error(`Unknown source template: ${name}`);
    return path.join(project, relative);
}

function sourceAvailable(name) {
    return fs.existsSync(sourcePath(name));
}

function withSourceTemplates(names, defineTests) {
    const missing = names.filter(name => !sourceAvailable(name));
    if (!missing.length) return defineTests();
    require('node:test').test(`source section not installed: ${missing.join(', ')}`, { skip: true }, () => {});
}

module.exports = { project, templates, sourcePath, sourceAvailable, withSourceTemplates };
