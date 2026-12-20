const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '..', 'static', 'settings.js'), 'utf8');

function environment(initial = {}) {
    const stored = new Map(Object.entries(initial));
    const document = {
        documentElement: { lang: 'en', classList: { toggle() {} } },
        body: { classList: { toggle() {} } },
        querySelectorAll: () => [],
        addEventListener() {}
    };
    const window = {
        localStorage: {
            getItem: key => (stored.has(key) ? stored.get(key) : null),
            setItem: (key, value) => stored.set(key, value)
        },
        addEventListener() {},
        dispatchEvent() {}
    };
    vm.runInNewContext(source, { window, document, CustomEvent: class {} });
    return { api: window.WinMNGSettings, stored };
}

test('relay pages share the persisted language choice with the manager UI', () => {
    const { api, stored } = environment();
    assert.equal(api.get().language, 'en', 'English is the default relay language');
    api.set({ language: 'vi' });
    assert.equal(JSON.parse(stored.get('winmng.settings')).language, 'vi');
    const reloaded = environment(Object.fromEntries(stored)).api;
    assert.equal(reloaded.get().language, 'vi', 'the relay settings page reuses the same storage key');
    reloaded.set({ language: 'en' });
    assert.equal(reloaded.get().language, 'en');
});

test('registration delay is bounded and never shrinks a pending wait', () => {
    const { api, stored } = environment();
    assert.equal(api.registration(0), 0);
    assert.equal(api.registration(-5), 0);
    assert.equal(api.registration(Number.NaN), 0);
    assert.equal(api.registration(999999), 0, 'absurd delays are ignored');
    assert.equal(stored.has('winmng.relay.registration'), false);
    const first = api.registration(600);
    assert.ok(first >= 1 && first <= 1, `600 ms rounds up to 1 s, got ${first}`);
    const until = Number(stored.get('winmng.relay.registration'));
    const second = api.registration(300);
    assert.equal(second, 1, 'a shorter later delay keeps the longer pending wait');
    assert.equal(Number(stored.get('winmng.relay.registration')), until);
});
