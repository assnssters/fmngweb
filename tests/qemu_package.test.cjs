const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');

test('QEMU publisher includes only manifest/GUI, hashes exact reproducible ZIP and refuses overwrite', async () => {
    const temporary = await fs.mkdtemp(path.join(os.tmpdir(), 'winmng-qemu-publish-'));
    try {
        const publisher = path.resolve(__dirname, '../modules/qemu/package.cjs');
        const first = path.join(temporary, 'kho module có dấu'), second = path.join(temporary, 'second');
        for (const destination of [first, second]) {
            const result = spawnSync(process.execPath, [publisher, destination], { encoding: 'utf8' });
            assert.equal(result.status, 0, result.stderr);
        }
        const catalog = JSON.parse(await fs.readFile(path.join(first, 'index.json'), 'utf8'));
        const manifest = JSON.parse(await fs.readFile(path.resolve(__dirname, '../modules/qemu/manifest.json'), 'utf8'));
        const release = catalog.modules[0].versions[0];
        assert.equal(catalog.modules[0].id, manifest.id);
        assert.equal(release.version, manifest.version);
        const archive = await fs.readFile(path.join(first, release.url));
        assert.equal(release.sha256, crypto.createHash('sha256').update(archive).digest('hex'));
        assert.deepEqual(archive, await fs.readFile(path.join(second, release.url)));
        const end = archive.subarray(-22);
        assert.equal(end.readUInt32LE(0), 0x06054b50);
        assert.equal(end.readUInt16LE(10), 2);
        let offset = 0;
        const files = new Map();
        while (archive.readUInt32LE(offset) === 0x04034b50) {
            assert.equal(archive.readUInt16LE(offset + 8), 0, 'stored ZIP');
            const size = archive.readUInt32LE(offset + 18), length = archive.readUInt16LE(offset + 26);
            const name = archive.subarray(offset + 30, offset + 30 + length).toString('utf8');
            const start = offset + 30 + length;
            files.set(name, archive.subarray(start, start + size));
            offset = start + size;
        }
        assert.deepEqual([...files.keys()], ['manifest.json', 'gui.html']);
        for (const [name, bytes] of files) {
            assert.deepEqual(bytes, await fs.readFile(path.resolve(__dirname, '../modules/qemu', name)));
        }
        const before = await fs.readFile(path.join(first, 'index.json'));
        const duplicate = spawnSync(process.execPath, [publisher, first], { encoding: 'utf8' });
        assert.notEqual(duplicate.status, 0);
        assert.match(duplicate.stderr, /EEXIST/);
        assert.deepEqual(before, await fs.readFile(path.join(first, 'index.json')));
        assert.deepEqual(archive, await fs.readFile(path.join(first, release.url)));
        const missing = spawnSync(process.execPath, [publisher], { encoding: 'utf8' });
        assert.notEqual(missing.status, 0);
        assert.match(missing.stderr, /Usage:/);
    } finally {
        await fs.rm(temporary, { recursive: true, force: true });
    }
});
