const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const { project, templates, sourcePath, sourceAvailable } = require('./source_paths.cjs');

const vendor = path.join(project, 'static', 'vendor');
const embedded = fs.readFileSync(path.join(project, 'src', 'assets.rs'), 'utf8');

function filesUnder(directory) {
    return fs.readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
        const file = path.join(directory, entry.name);
        return entry.isDirectory() ? filesUnder(file) : [file];
    });
}

test('every browser dependency and license is embedded with no CDN needed by templates', () => {
    for (const file of filesUnder(vendor)) {
        if (!/\.(?:js|css|woff2)$/.test(file) && !file.includes(`${path.sep}licenses${path.sep}`)) continue;
        const relative = path.relative(path.join(project, 'static'), file).split(path.sep).join('/');
        assert.ok(embedded.includes(`include_bytes!("../static/${relative}")`), `${relative} must ship in the standalone executable`);
        const bytes = fs.readFileSync(file);
        assert.ok(bytes.length > 100, `${relative} must not be an empty download or error response`);
        assert.doesNotMatch(bytes.subarray(0, 100).toString(), /<!doctype html|<html/i);
        if (file.endsWith('.js')) new vm.Script(bytes.toString(), { filename: relative });
    }
    for (const name of Object.keys(templates).filter(sourceAvailable)) {
        const html = fs.readFileSync(sourcePath(name), 'utf8');
        assert.doesNotMatch(html, /<(?:script|link)\b[^>]*(?:src|href)\s*=\s*["'](?:https?:)?\/\//i, `${name} must start without a CDN connection`);
    }
});

test('embedded icon font URLs resolve both locally and behind a relay prefix', () => {
    const css = fs.readFileSync(path.join(vendor, 'fontawesome.min.css'), 'utf8');
    const fonts = Array.from(css.matchAll(/url\(["']?([^)'"\s]+)["']?\)/g), match => match[1]);
    assert.ok(fonts.length >= 4);
    for (const font of fonts) {
        assert.match(font, /^webfonts\/[^/]+\.woff2$/);
        const bytes = fs.readFileSync(path.join(vendor, font));
        assert.equal(bytes.subarray(0, 4).toString(), 'wOF2');
        const relayed = new URL(font, 'https://relay.invalid/winmng/client/web/static/vendor/fontawesome.min.css');
        assert.equal(relayed.pathname, `/winmng/client/web/static/vendor/${font}`);
    }
});

test('vendored Chart.js exposes the existing pinned version', () => {
    const context = vm.createContext({});
    vm.runInContext(fs.readFileSync(path.join(vendor, 'chart.umd.min.js'), 'utf8'), context);
    assert.equal(context.Chart.version, '4.4.8');
});
