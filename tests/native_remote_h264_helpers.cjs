// Independent protocol/decoded-image assertions shared by the isolated smoke
// and its static tests. No server encoder or browser renderer is imported.
const assert = require('node:assert/strict');

function annexBUnits(bytes) {
    const starts = [];
    for (let at = 0; at + 3 < bytes.length; at++) {
        let prefix = 0;
        if (bytes[at] === 0 && bytes[at + 1] === 0) {
            if (bytes[at + 2] === 1) prefix = 3;
            else if (bytes[at + 2] === 0 && bytes[at + 3] === 1) prefix = 4;
        }
        if (prefix) { starts.push({ at, payload: at + prefix }); at += prefix - 1; }
    }
    assert.equal(starts[0]?.at, 0, 'H.264 starts with an Annex B start code');
    return starts.map((start, index) => {
        const data = bytes.subarray(start.payload, starts[index + 1]?.at ?? bytes.length);
        assert.ok(data.length && !(data[0] & 0x80), 'complete H.264 NAL header');
        return { type: data[0] & 31, data };
    });
}

function sliceTypes(bytes) {
    return annexBUnits(bytes).filter(unit => [1, 5].includes(unit.type)).map(unit => {
        // Unescape RBSP before reading the first two unsigned Exp-Golomb
        // fields: first_mb_in_slice and slice_type. P is 0 (or all-P 5).
        const rbsp = [];
        for (let at = 1; at < unit.data.length; at++) {
            if (unit.data[at] === 3 && at >= 3 && unit.data[at - 1] === 0 && unit.data[at - 2] === 0) continue;
            rbsp.push(unit.data[at]);
        }
        let bit = 0;
        const read = () => {
            assert.ok(bit < rbsp.length * 8, 'complete H.264 slice header');
            return rbsp[bit >> 3] >> (7 - (bit++ & 7)) & 1;
        };
        const ue = () => {
            let zeroes = 0;
            while (!read()) assert.ok(++zeroes <= 31, 'bounded H.264 slice field');
            let value = 1;
            for (let i = 0; i < zeroes; i++) value = value * 2 + read();
            return value - 1;
        };
        ue();
        const type = ue();
        assert.ok(type <= 9, 'valid H.264 slice type');
        return type % 5;
    });
}

function imageError(reference, decoded, width, height, region = { x: 0, y: 0, width, height }) {
    assert.equal(reference.length, width * height * 3, 'reference RGB dimensions');
    assert.equal(decoded.length, reference.length, 'decoded RGB dimensions');
    assert.ok(region.x >= 0 && region.y >= 0 && region.width > 0 && region.height > 0 &&
        region.x + region.width <= width && region.y + region.height <= height, 'bounded image comparison');
    const luma = (bytes, at) => (77 * bytes[at] + 150 * bytes[at + 1] + 29 * bytes[at + 2]) / 256;
    let rgb = 0, luminance = 0, edges = 0, count = 0, edgeCount = 0;
    for (let y = region.y; y < region.y + region.height; y++) {
        for (let x = region.x; x < region.x + region.width; x++) {
            const at = (y * width + x) * 3;
            for (let c = 0; c < 3; c++) rgb += (decoded[at + c] - reference[at + c]) ** 2;
            const source = luma(reference, at), error = (luma(decoded, at) - source) ** 2;
            luminance += error; count++;
            if ((x > region.x && Math.abs(source - luma(reference, at - 3)) > 24) ||
                (y > region.y && Math.abs(source - luma(reference, at - width * 3)) > 24)) {
                edges += error; edgeCount++;
            }
        }
    }
    assert.ok(edgeCount > 0, 'detailed reference contains real edges');
    return { rgbMse: rgb / (count * 3), lumaMse: luminance / count, edgeMse: edges / edgeCount };
}

function assertQualityInfluence(samples) {
    assert.deepEqual(samples.map(sample => sample.quality), [10, 55, 100]);
    const [low, middle, high] = samples;
    for (const sample of samples) {
        assert.ok(Number.isSafeInteger(sample.bytes) && sample.bytes > 0, 'measured H.264 payload size');
        for (const metric of ['rgbMse', 'lumaMse', 'edgeMse']) {
            assert.ok(Number.isFinite(sample.error[metric]) && sample.error[metric] >= 0, 'measured decoded distortion');
        }
    }
    assert.ok(high.bytes > low.bytes * 1.10 && high.bytes > low.bytes + 256,
        `Quality must change real IDR detail/size, not only JSON: Q10 ${low.bytes} B, Q100 ${high.bytes} B`);
    assert.ok(middle.bytes > low.bytes * 1.02 && high.bytes > middle.bytes * 1.02,
        `intermediate Quality has intermediate IDR size: ${samples.map(sample => sample.bytes)} B`);
    for (const metric of ['lumaMse', 'edgeMse']) {
        assert.ok(high.error[metric] < low.error[metric] * 0.80,
            `Q100 must materially reduce decoded ${metric}: Q10 ${low.error[metric]}, Q100 ${high.error[metric]}`);
        assert.ok(middle.error[metric] < low.error[metric] * 0.98 && high.error[metric] < middle.error[metric] * 0.98,
            `intermediate Quality has intermediate decoded ${metric}: ${samples.map(sample => sample.error[metric])}`);
    }
}

module.exports = { annexBUnits, sliceTypes, imageError, assertQualityInfluence };
