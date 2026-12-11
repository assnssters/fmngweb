// Exercise source-folder removal in a temporary copy; the real source is untouched.
// node tests/source_features_smoke.cjs
// WINMNG_FEATURE_TARGET_DIR may point to a separate, reusable Cargo cache.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');

const project = path.resolve(__dirname, '..');

async function cargo(source, env, args) {
    return new Promise((resolve, reject) => {
        const child = spawn('cargo', args, { cwd: source, env, stdio: ['ignore', 'pipe', 'pipe'] });
        let output = '', errors = '';
        const record = (data, isError) => {
            if (isError) errors += data;
            else output += data;
            if (output.length + errors.length > 4 * 1024 * 1024) {
                child.kill();
                reject(new Error('Cargo output exceeded 4 MiB'));
            }
        };
        child.stdout.on('data', data => record(data, false));
        child.stderr.on('data', data => record(data, true));
        child.on('error', reject);
        child.on('exit', code => {
            if (code === 0) return resolve(output);
            const details = output.split('\n').flatMap(line => {
                try {
                    const message = JSON.parse(line);
                    return message.reason === 'compiler-message' ? [message.message.rendered || message.message.message] : [];
                } catch { return [line]; }
            }).join('\n');
            reject(new Error(`cargo ${args.join(' ')} failed (${code}):\n${errors}\n${details}`));
        });
    });
}

async function main() {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-source-features-'));
    const source = path.join(temporary, 'source');
    const features = path.join(source, 'src/features');
    const originals = path.join(temporary, 'features');
    const env = {
        ...process.env,
        CARGO_TARGET_DIR: path.resolve(process.env.WINMNG_FEATURE_TARGET_DIR || path.join(temporary, 'target'))
    };
    delete env.WINMNG_UI_FIXTURE_DIR;
    try {
        await fs.mkdir(source);
        for (const name of ['Cargo.toml', 'Cargo.lock', 'build.rs', 'src', 'static']) {
            await fs.cp(path.join(project, name), path.join(source, name), { recursive: true });
        }
        await fs.cp(features, originals, { recursive: true });
        const names = [];
        for (const entry of await fs.readdir(originals, { withFileTypes: true })) {
            if (!entry.isDirectory()) continue;
            try { await fs.access(path.join(originals, entry.name, 'mod.rs')); }
            catch { continue; }
            names.push(entry.name);
        }
        names.sort();
        assert.ok(names.length, 'there are built-in sections to remove');
        const cases = names.map(name => [name]);
        cases.push(names);
        for (const removed of cases) {
            await fs.rm(features, { recursive: true, force: true });
            await fs.cp(originals, features, { recursive: true });
            for (const name of removed) await fs.rm(path.join(features, name), { recursive: true });
            const label = removed.length === names.length ? 'all sections' : removed[0];
            await cargo(source, env, ['clippy', '--all-targets', '--locked', '--offline', '--', '-D', 'warnings']);
            const output = await cargo(source, env, [
                'test', '--all-targets', '--locked', '--offline', '--message-format=json', 'ui_tests::'
            ]);
            assert.match(output, /test result: ok\. [1-9]\d* passed; 0 failed/, label + ' HTTP/template UI tests');
            const messages = output.split('\n').flatMap(line => {
                try { return [JSON.parse(line)]; } catch { return []; }
            });
            const build = messages.find(message => message.reason === 'build-script-executed' && /winmng@/.test(message.package_id));
            assert.ok(build?.out_dir, label + ' build-script output');
            const modules = await fs.readFile(path.join(build.out_dir, 'feature_modules.rs'), 'utf8');
            const registry = await fs.readFile(path.join(build.out_dir, 'feature_registry.rs'), 'utf8');
            for (const name of removed) {
                assert.ok(!modules.includes(`mod ${name};`), name + ' source is absent');
                assert.ok(!registry.includes(`crate::${name}::`), name + ' routes and menu are absent');
                assert.ok(!registry.includes(`features/${name}/`), name + ' assets are absent');
                assert.ok(!build.cfgs.includes(`winmng_feature="${name}"`), name + ' cfg is absent');
            }
            console.log(`Source removal passed: ${label}; Clippy, HTTP contracts, templates, navigation and generated registry.`);
        }
        console.log(`Source feature smoke passed: ${cases.length} configurations, temporary source/data only.`);
    } finally {
        await fs.rm(temporary, { recursive: true, force: true });
    }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
