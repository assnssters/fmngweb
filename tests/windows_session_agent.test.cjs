const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { test } = require('node:test');

const root = path.resolve(__dirname, '..');
const launch = fs.readFileSync(path.join(root, 'src/session_launch.rs'), 'utf8');
const agent = fs.readFileSync(path.join(root, 'src/windows_agent.rs'), 'utf8');

test('Task Scheduler liveness reads the State COM property instead of nonexistent GetState', () => {
  const liveness = launch.match(/pub fn task_scheduler_agent_running\([^]*?\n\}/)?.[0];
  assert.ok(liveness);
  assert.match(liveness, /task\.property\("State"\)/);
  assert.doesNotMatch(liveness, /\.call\("GetState"/);
  assert.match(liveness, /Ok\(VariantArg::I32\(4\)\)/);
});

test('COM property reads and method calls retain their distinct dispatch flags', () => {
  const property = launch.match(/fn property\([^]*?\n    \}/)?.[0];
  const call = launch.match(/fn call\([^]*?\n    \}/)?.[0];
  assert.match(property || '', /self\.invoke\(name, &\[\], DISPATCH_PROPERTYGET\)/);
  assert.match(call || '', /self\.invoke\(name, args, DISPATCH_METHOD\)/);
  assert.match(launch, /fn invoke\([^]*?flags: u16[^]*?LOCALE_USER_DEFAULT,\s*flags,/);
});

test('scheduled agent reuse keeps its original port without bypassing token or health checks', () => {
  assert.match(agent, /Some\(task\), _\) => super::session_launch::task_scheduler_agent_running\(task\)/);
  assert.match(agent, /if alive && agent\.token == token \{[^]*?return Ok\(agent\.port\);/);
  assert.match(agent, /let reused_port = native::ensure_agent\(session_id, &token, candidate\)/);
  assert.match(agent, /if reused_port != port \{[^]*?return Err\(/);
  assert.match(agent, /get\(format!\("http:\/\/127\.0\.0\.1:\{reused_port\}\/health"\)\)\s*\.header\("X-Winmng-Agent-Token", &token\)/);
  assert.match(agent, /Reused session agent did not return authenticated HTTP 204/);
});
