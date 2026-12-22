const assert = require('node:assert/strict');
const test = require('node:test');
const { annexBUnits, sliceTypes, imageError, assertQualityInfluence } = require('./native_remote_h264_helpers.cjs');

test('native H264 smoke distinguishes real P slices from non-IDR intra slices', () => {
    const packet = Buffer.from([0, 0, 0, 1, 0x65, 0xb8, 0, 0, 1, 0x41, 0xe0]);
    assert.deepEqual(annexBUnits(packet).map(unit => unit.type), [5, 1]);
    assert.deepEqual(sliceTypes(packet), [2, 0]);
    assert.deepEqual(sliceTypes(Buffer.from([0, 0, 1, 0x41, 0xb8])), [2]);
    assert.throws(() => annexBUnits(Buffer.from('not h264')), /Annex B/);
    assert.throws(() => sliceTypes(Buffer.from([0, 0, 1, 0x41, 0])), /slice header/);
});

test('native H264 quality oracle measures decoded pixels and text edges', () => {
    const source = Buffer.from([0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 255, 255]);
    const blurred = Buffer.from([40, 40, 40, 215, 215, 215, 40, 40, 40, 215, 215, 215]);
    assert.deepEqual(imageError(source, source, 2, 2), { rgbMse: 0, lumaMse: 0, edgeMse: 0 });
    assert.deepEqual(imageError(source, blurred, 2, 2), { rgbMse: 1600, lumaMse: 1600, edgeMse: 1600 });
    assert.throws(() => imageError(source, blurred.subarray(1), 2, 2), /decoded RGB/);
    assert.throws(() => imageError(Buffer.alloc(12), Buffer.alloc(12), 2, 2), /real edges/);
});

test('native H264 quality regression rejects ignored quality, size-only changes and endpoint-only switches', () => {
    const samples = [10, 55, 100].map((quality, index) => ({ quality, bytes: [1000, 2000, 4000][index],
        error: { rgbMse: [100, 30, 5][index], lumaMse: [100, 30, 5][index], edgeMse: [200, 60, 10][index] } }));
    assert.doesNotThrow(() => assertQualityInfluence(samples));
    assert.throws(() => assertQualityInfluence(samples.map(sample => ({ ...sample, bytes: 1000, error: samples[0].error }))), /real IDR/);
    assert.throws(() => assertQualityInfluence(samples.map(sample => ({ ...sample, error: samples[0].error }))), /reduce decoded/);
    assert.throws(() => assertQualityInfluence(samples.map((sample, index) => index === 1 ? { ...sample, bytes: samples[0].bytes } : sample)), /intermediate/);
    assert.throws(() => assertQualityInfluence(samples.map((sample, index) => index === 1 ? { ...sample, error: samples[0].error } : sample)), /intermediate/);
});
