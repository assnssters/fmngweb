require('./source_paths.cjs').withSourceTemplates(['app_module_detail.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { sourcePath } = require('./source_paths.cjs');
const { test } = require('node:test');
const tick = () => new Promise(resolve => setImmediate(resolve));

test('module detail page has iframe for GUI modules',()=>{
    const html=fs.readFileSync(sourcePath('app_module_detail.html'),'utf8');
    const iframe=html.match(/<iframe\b[^>]*\bid="module-gui"[^>]*>/)?.[0];
    assert.ok(iframe,'module GUI iframe exists');
    assert.match(iframe,/\ballow="fullscreen"/);
    assert.match(iframe,/\ballowfullscreen(?:\s|>)/);
});

test('module detail page has no configuration tabs or back-to-store link',()=>{
    const html=fs.readFileSync(sourcePath('app_module_detail.html'),'utf8');
    assert.doesNotMatch(html,/module-tab-overview/);
    assert.doesNotMatch(html,/module-tab-files/);
    assert.doesNotMatch(html,/module-tab-output/);
    assert.doesNotMatch(html,/module-tab-update/);
    assert.doesNotMatch(html,/module-field-/);
    assert.doesNotMatch(html,/module-log/);
    assert.doesNotMatch(html,/module-update-/);
    assert.doesNotMatch(html,/← Modules/);
    assert.doesNotMatch(html,/href="\/app_modules"/);
});

test('module detail page has module name header and status',()=>{
    const html=fs.readFileSync(sourcePath('app_module_detail.html'),'utf8');
    assert.match(html,/id="module-name"/);
    assert.match(html,/id="module-running"/);
    assert.match(html,/id="module-status"/);
});
});
