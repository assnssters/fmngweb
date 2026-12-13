#!/usr/bin/env node
// Publish only maintained QEMU source assets; no dependencies or user data.
const fs = require('node:fs/promises');
const path = require('node:path');
const crypto = require('node:crypto');

function zip(files) {
    const local = [], central = [];
    let offset = 0;
    for (const [filename, bytes] of files) {
        const name = Buffer.from(filename);
        let crc = 0xffffffff;
        for (const byte of bytes) {
            crc ^= byte;
            for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
        }
        crc = (crc ^ 0xffffffff) >>> 0;
        const header = Buffer.alloc(30), entry = Buffer.alloc(46);
        header.writeUInt32LE(0x04034b50); header.writeUInt16LE(20, 4);
        header.writeUInt16LE(0x800, 6); header.writeUInt16LE(33, 12);
        header.writeUInt32LE(crc, 14); header.writeUInt32LE(bytes.length, 18);
        header.writeUInt32LE(bytes.length, 22); header.writeUInt16LE(name.length, 26);
        local.push(header, name, bytes);
        entry.writeUInt32LE(0x02014b50); entry.writeUInt16LE(0x314, 4);
        entry.writeUInt16LE(20, 6); entry.writeUInt16LE(0x800, 8);
        entry.writeUInt16LE(33, 14); entry.writeUInt32LE(crc, 16);
        entry.writeUInt32LE(bytes.length, 20); entry.writeUInt32LE(bytes.length, 24);
        entry.writeUInt16LE(name.length, 28); entry.writeUInt32LE((0o100644 << 16) >>> 0, 38);
        entry.writeUInt32LE(offset, 42); central.push(entry, name);
        offset += header.length + name.length + bytes.length;
    }
    const directory = Buffer.concat(central), end = Buffer.alloc(22);
    end.writeUInt32LE(0x06054b50); end.writeUInt16LE(files.length, 8);
    end.writeUInt16LE(files.length, 10); end.writeUInt32LE(directory.length, 12);
    end.writeUInt32LE(offset, 16);
    return Buffer.concat([...local, directory, end]);
}

async function main() {
    const args = process.argv.slice(2);
    if (args.length === 1 && ['--help', '-h'].includes(args[0])) {
        console.log('Usage: node modules/qemu/package.cjs NEW_OUTPUT_DIRECTORY');
        return;
    }
    if (args.length !== 1 || args[0].startsWith('-')) {
        throw Error('Usage: node modules/qemu/package.cjs NEW_OUTPUT_DIRECTORY');
    }
    const files = await Promise.all(['manifest.json', 'gui.html'].map(async name => {
        const bytes = await fs.readFile(path.join(__dirname, name));
        if (bytes.length > 2 * 1024 * 1024) throw Error(name + ' exceeds the publishing limit');
        return [name, bytes];
    }));
    const manifest = JSON.parse(files[0][1].toString('utf8'));
    if (manifest.id !== 'qemu' || manifest.runtime !== 'builtin:qemu' ||
        manifest.gui?.file !== 'gui.html' || typeof manifest.version !== 'string' ||
        !/^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$/.test(manifest.version)) {
        throw Error('Expected a versioned external QEMU manifest using gui.html');
    }
    const filename = 'qemu-' + manifest.version + '.zip', archive = zip(files);
    const sha256 = crypto.createHash('sha256').update(archive).digest('hex');
    const catalog = { name: 'WinMNG QEMU', modules: [{
        id: manifest.id, name: manifest.name, description: manifest.description,
        versions: [{ version: manifest.version, url: filename, sha256 }]
    }] };
    const destination = path.resolve(args[0]), created = [];
    // A fresh directory avoids replacing an existing catalog or package.
    await fs.mkdir(destination);
    try {
        for (const [name, bytes] of [[filename, archive], ['index.json', JSON.stringify(catalog, null, 2) + '\n']]) {
            const target = path.join(destination, name);
            await fs.writeFile(target, bytes, { flag: 'wx', mode: 0o644 });
            created.push(target);
        }
    } catch (error) {
        for (const target of created) await fs.unlink(target).catch(() => {});
        await fs.rmdir(destination).catch(() => {});
        throw error;
    }
    console.log(destination);
    console.log(filename + ' SHA256 ' + sha256);
}

main().catch(error => { console.error(error.message); process.exitCode = 1; });
