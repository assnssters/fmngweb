// Render with the real Rust MiniJinja environment in a test harness.
// This never starts the winmng executable or reads its runtime data directory.
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { project } = require('./source_paths.cjs');

async function sourceFixtures() {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-ui-source-'));
    try {
        await new Promise((resolve, reject) => {
            const child = spawn('cargo', ['test', '--locked', 'ui_source_fixtures', '--', '--nocapture'], {
                cwd: project,
                env: { ...process.env, WINMNG_UI_FIXTURE_DIR: directory },
                stdio: ['ignore', 'pipe', 'pipe']
            });
            let output = '';
            child.stdout.on('data', chunk => { output += chunk; });
            child.stderr.on('data', chunk => { output += chunk; });
            child.on('error', reject);
            child.on('exit', code => code === 0 ? resolve() : reject(new Error(`UI fixture renderer exited ${code}:\n${output}`)));
        });
        return { directory, cleanup: () => fs.rm(directory, { recursive: true, force: true }) };
    } catch (error) {
        await fs.rm(directory, { recursive: true, force: true });
        throw error;
    }
}

function publicAssetPath(pathname) {
    if (!pathname.startsWith('/static/')) return null;
    const relative = pathname.slice('/static/'.length);
    if (relative === 'public.css' || relative === 'public.js' || relative === 'login.css') return path.join(project, 'src/ui', relative);
    const file = path.resolve(project, 'static', relative);
    return file.startsWith(path.join(project, 'static') + path.sep) ? file : null;
}

module.exports = { sourceFixtures, publicAssetPath };
