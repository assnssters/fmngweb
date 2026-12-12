require('./source_paths.cjs').withSourceTemplates(['shell.html'], () => {
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const { sourcePath } = require('./source_paths.cjs');

const script = fs.readFileSync(sourcePath('shell.html'), 'utf8').match(/<script>([\s\S]*?)<\/script>/)[1];

function viewportClient() {
    const properties = {};
    const frames = [];
    const bar = { style:{}, offsetHeight:72 };
    const viewport = { offsetTop:0, offsetLeft:0, width:390, height:844, scale:1 };
    const context = vm.createContext({
        navigator:{ maxTouchPoints:1 },
        document:{ getElementById:() => null },
        window:{ visualViewport:viewport, addEventListener() {}, matchMedia:() => ({ matches:true }) },
        requestAnimationFrame(callback) { frames.push(callback); return frames.length; },
        setTimeout, clearTimeout, TextEncoder, TextDecoder, WebSocket:{ OPEN:1 }
    });
    vm.runInContext(script, context);
    context.document = {
        getElementById:id => id === 'mobileTerminalBar' ? bar : null,
        querySelector:() => ({ offsetHeight:60 }),
        documentElement:{ style:{ setProperty(key, value) { properties[key] = value; } } }
    };
    const fits = [];
    const tab = {
        container:{ clientWidth:370, clientHeight:680 },
        fitAddon:{ fit() {
            // Capture the actual dimensions handed to FitAddon, as its DOM
            // measurement will do before deciding whether to resize the PTY.
            fits.push([properties['--shell-viewport-width'], properties['--shell-viewport-height']]);
        } }
    };
    context.testTab = tab;
    vm.runInContext("tabs.test = testTab; activeTabId = 'test';", context);
    function refresh(values = {}) {
        Object.assign(viewport, values);
        context.refreshMobileViewport();
        while (frames.length) frames.shift()();
    }
    return { context, properties, viewport, bar, fits, refresh };
}

test('pinch zoom and pan keep terminal layout unchanged while shortcuts track the visible screen', () => {
    const client = viewportClient();
    client.refresh();
    const normalLayout = client.fits.at(-1);
    const fitCount = client.fits.length;
    client.refresh({ scale:2, width:195, height:422, offsetLeft:73, offsetTop:120 });
    assert.equal(client.fits.length, fitCount, 'pinch pan must not repeatedly invoke FitAddon or resize the PTY');
    assert.deepEqual(client.fits.at(-1), normalLayout, 'pinch must not shrink or reflow the terminal grid');
    assert.equal(client.properties['--shell-viewport-left'], '0px');
    assert.equal(client.properties['--shell-viewport-top'], '0px');
    assert.equal(client.bar.style.width, '195px');
    assert.equal(client.bar.style.left, '73px');
    assert.equal(client.bar.style.top, '470px');
    assert.equal(client.properties['--shell-input-left'], '81px', 'IME caret remains in the visible viewport');
    client.refresh({ scale:1.5, width:260, height:844 / 1.5, offsetLeft:60, offsetTop:40 });
    assert.deepEqual(client.fits.at(-1), normalLayout, 'a partial zoom back keeps the same layout');
    client.refresh({ scale:1, width:390, height:844, offsetLeft:0, offsetTop:0 });
    assert.deepEqual(client.fits.at(-1), normalLayout, 'zoom reset restores the original geometry');
    assert.equal(client.bar.style.width, '390px');
    assert.equal(client.bar.style.top, '772px');
});

test('keyboard and rotation continue resizing the terminal independently of native zoom', () => {
    const client = viewportClient();
    client.refresh();
    client.refresh({ height:480, offsetTop:24 });
    assert.deepEqual(client.fits.at(-1), ['390px', '480px']);
    assert.equal(client.properties['--shell-viewport-top'], '24px');
    assert.equal(client.bar.style.top, '432px');
    client.refresh({ scale:2, width:195, height:240, offsetLeft:30, offsetTop:80 });
    assert.deepEqual(client.fits.at(-1), ['390px', '480px'], 'zoom preserves keyboard layout');
    client.refresh({ height:180 });
    assert.deepEqual(client.fits.at(-1), ['390px', '360px'], 'changed keyboard geometry remains responsive while zoomed');
    client.refresh({ width:422, height:195, offsetLeft:20, offsetTop:30 });
    assert.deepEqual(client.fits.at(-1), ['844px', '390px'], 'rotation changes layout dimensions while zoomed');
    client.refresh({ scale:1, width:844, height:390, offsetLeft:0, offsetTop:0 });
    assert.deepEqual(client.fits.at(-1), ['844px', '390px']);
    assert.equal(client.properties['--shell-viewport-top'], '0px');
    assert.equal(client.bar.style.top, '318px');
});

test('switching between terminals fits each controller while a viewer preserves the shared grid', () => {
    const client = viewportClient();
    client.refresh();
    assert.equal(client.fits.length, 1);
    let secondFits = 0;
    let viewerFits = 0;
    client.context.secondTab = {
        controlled:true,
        container:{ clientWidth:370, clientHeight:680 },
        fitAddon:{ fit() { secondFits++; } }
    };
    client.context.viewerTab = {
        controlled:false,
        container:{ clientWidth:370, clientHeight:680 },
        fitAddon:{ fit() { viewerFits++; } }
    };
    vm.runInContext("tabs.second = secondTab; tabs.viewer = viewerTab; activeTabId = 'second';", client.context);
    client.refresh();
    assert.equal(secondFits, 1, 'a different terminal fits even when the viewport is unchanged');
    client.refresh({ scale:2, width:195, height:422, offsetTop:120, offsetLeft:40 });
    assert.equal(secondFits, 1, 'pinch still preserves the selected terminal grid');
    vm.runInContext("activeTabId = 'viewer';", client.context);
    client.refresh();
    assert.equal(viewerFits, 0, 'viewing another terminal cannot resize its shared grid');
    vm.runInContext("activeTabId = 'test';", client.context);
    client.refresh();
    assert.equal(client.fits.length, 2, 'returning to the first controller restores its fit');
});
});
