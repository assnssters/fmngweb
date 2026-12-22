const assert = require('node:assert/strict');
const test = require('node:test');
const { answerConPtyQueries, cmdReady } = require('./shell_windows_smoke.cjs');

test('Windows smoke waits for an owned visible CMD prompt, not a title redirection', () => {
    const socket = { negotiated:true, state:{ controlled:true },
        output:'\x1b]0;C:\\Windows\\System32\\cmd.exe /K "chcp 65001 >nul"\x07' };
    assert.equal(cmdReady(socket), false);
    socket.output += '\x1b]0;WINMNG_SHELL_READY>\x1b\\';
    assert.equal(cmdReady(socket), false, 'even the full prompt inside OSC is not screen output');
    socket.output += '\x1b[32mWINMNG_SHELL_READY>\x1b[0m';
    assert.equal(cmdReady(socket), true);
    socket.state.controlled = false;
    assert.equal(cmdReady(socket), false);
    socket.state.controlled = true;
    socket.negotiated = false;
    assert.equal(cmdReady(socket), false);
    socket.negotiated = true;
    socket.output = '\x1b]0;WINMNG_SHELL_READY>';
    assert.equal(cmdReady(socket), false, 'an incomplete title is not a visible prompt either');
});

test('Windows smoke answers split ConPTY cursor and device queries exactly once', () => {
    const query = '\x1b[6n\x1b[c\x1b[0c';
    for (let boundary = 0; boundary <= query.length; boundary++) {
        const sent = [];
        const socket = { state:{ controlled:true }, send:value => sent.push(value) };
        const answered = answerConPtyQueries(socket);
        socket.onOutput(query.slice(0, boundary));
        socket.onOutput(query.slice(boundary));
        socket.onOutput('ordinary output');
        assert.deepEqual(sent, ['\x1b[1;1R', '\x1b[?1;2c', '\x1b[?1;2c'], 'split at ' + boundary);
        assert.deepEqual(answered, { cursor:1, attributes:2 });
    }
    const sent = [];
    const socket = { state:{ controlled:true }, send:value => sent.push(value) };
    answerConPtyQueries(socket);
    for (const character of query) socket.onOutput(character);
    assert.deepEqual(sent, ['\x1b[1;1R', '\x1b[?1;2c', '\x1b[?1;2c']);
});

test('Windows smoke query replies remain controller-only across ownership changes', () => {
    const sent = [];
    const socket = { state:{ controlled:false }, send:value => sent.push(value) };
    const answered = answerConPtyQueries(socket);
    socket.onOutput('\x1b[6n\x1b[c');
    assert.deepEqual(sent, []);
    socket.state.controlled = true;
    socket.onOutput('\x1b[6');
    socket.state.controlled = false;
    socket.onOutput('n');
    socket.state.controlled = true;
    socket.onOutput('n');
    assert.deepEqual(sent, [], 'a partial query cannot cross a non-owner output interval');
    socket.onOutput('\x1b[6n');
    assert.deepEqual(sent, ['\x1b[1;1R']);
    assert.deepEqual(answered, { cursor:1, attributes:0 });
});
