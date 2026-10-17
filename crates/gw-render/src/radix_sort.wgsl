// Portable LSD radix sort of u32 keys with u32 values, 8 bits per pass.
//
// Uses only workgroup memory and atomics (no subgroup operations), so it runs
// on any WebGPU implementation. Each pass is:
//   count   - per-block digit histograms, stored digit-major: hist[digit * num_blocks + block]
//   scan    - exclusive prefix sum over hist (hierarchical, via scan + add_sums),
//             which turns each entry into the block's first output slot for that digit
//   scatter - stable write of every key/value to its sorted position
//
// Every entry point declares only the bindings it uses; pipelines use automatic layouts.
//
// The number of keys is read from `sort_len` on the GPU, so a shader can
// produce it: `args` turns it into the indirect dispatches of `count` and
// `scatter`, and the histogram is laid out for that many blocks. The scan
// runs over the histogram as allocated (for the capacity); the used part is
// a prefix of it, which entries after it can't change.

struct Params {
    // Bit offset of the digit sorted by this pass.
    shift: u32,
    // Length of `scan_data` (scan/add_sums only).
    len: u32,
    _pad: vec2<u32>,
};

const WG: u32 = 256u;
const TILES: u32 = 8u;
const BLOCK: u32 = 2048u; // WG * TILES
const SCAN_BLOCK: u32 = 512u; // 2 * WG

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> keys_in: array<u32>;
@group(0) @binding(2) var<storage, read_write> hist: array<u32>;
@group(0) @binding(3) var<storage, read> vals_in: array<u32>;
@group(0) @binding(4) var<storage, read_write> keys_out: array<u32>;
@group(0) @binding(5) var<storage, read_write> vals_out: array<u32>;
@group(0) @binding(6) var<storage, read_write> scan_data: array<u32>;
@group(0) @binding(7) var<storage, read_write> scan_sums: array<u32>;
// The number of keys to sort, in the first word.
@group(0) @binding(8) var<storage, read> sort_len: array<u32>;
// Indirect dispatch arguments for `count` and `scatter` (x, y, z).
@group(0) @binding(9) var<storage, read_write> dispatch: array<u32>;

// Number of BLOCK-sized blocks covering the keys.
fn num_blocks() -> u32 {
    return (sort_len[0] + BLOCK - 1u) / BLOCK;
}

@compute @workgroup_size(1)
fn args() {
    dispatch[0] = num_blocks();
    dispatch[1] = 1u;
    dispatch[2] = 1u;
}

var<workgroup> local_hist: array<atomic<u32>, 256>;

@compute @workgroup_size(256)
fn count(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    atomicStore(&local_hist[lid], 0u);
    workgroupBarrier();
    let n = sort_len[0];
    let start = wg.x * BLOCK;
    for (var t = 0u; t < TILES; t++) {
        let i = start + t * WG + lid;
        if i < n {
            let digit = (keys_in[i] >> params.shift) & 0xffu;
            atomicAdd(&local_hist[digit], 1u);
        }
    }
    workgroupBarrier();
    hist[lid * num_blocks() + wg.x] = atomicLoad(&local_hist[lid]);
}

// One bit per thread for each digit: digit_masks[digit * 8 + thread / 32].
var<workgroup> digit_masks: array<atomic<u32>, 2048>;
// Next output slot for each digit.
var<workgroup> next_slot: array<u32, 256>;

@compute @workgroup_size(256)
fn scatter(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    // After the scan, hist holds this block's first slot for each digit.
    next_slot[lid] = hist[lid * num_blocks() + wg.x];
    let n = sort_len[0];
    let start = wg.x * BLOCK;
    let word = lid / 32u;
    let bit = 1u << (lid % 32u);

    for (var t = 0u; t < TILES; t++) {
        for (var w = 0u; w < 8u; w++) {
            atomicStore(&digit_masks[lid * 8u + w], 0u);
        }
        workgroupBarrier();

        let i = start + t * WG + lid;
        let valid = i < n;
        var key = 0u;
        var digit = 0u;
        if valid {
            key = keys_in[i];
            digit = (key >> params.shift) & 0xffu;
            atomicOr(&digit_masks[digit * 8u + word], bit);
        }
        workgroupBarrier();

        if valid {
            // Rank among this tile's keys with the same digit = number of
            // lower-numbered threads that set a bit in this digit's mask.
            // Lower thread = earlier element, which keeps the sort stable.
            var rank = countOneBits(atomicLoad(&digit_masks[digit * 8u + word]) & (bit - 1u));
            for (var w = 0u; w < word; w++) {
                rank += countOneBits(atomicLoad(&digit_masks[digit * 8u + w]));
            }
            let dst = next_slot[digit] + rank;
            keys_out[dst] = key;
            vals_out[dst] = vals_in[i];
        }
        workgroupBarrier();

        // Thread `lid` advances the slot of digit `lid` past this tile.
        var total = 0u;
        for (var w = 0u; w < 8u; w++) {
            total += countOneBits(atomicLoad(&digit_masks[lid * 8u + w]));
        }
        next_slot[lid] += total;
        workgroupBarrier();
    }
}

var<workgroup> scan_tmp: array<u32, 256>;

// Exclusive scan of each SCAN_BLOCK-sized block of scan_data, in place.
// Writes each block's total to scan_sums[block].
@compute @workgroup_size(256)
fn scan(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let i0 = wg.x * SCAN_BLOCK + 2u * lid;
    var a = 0u;
    var b = 0u;
    if i0 < params.len {
        a = scan_data[i0];
    }
    if i0 + 1u < params.len {
        b = scan_data[i0 + 1u];
    }
    let pair = a + b;
    scan_tmp[lid] = pair;
    workgroupBarrier();

    // Hillis-Steele inclusive scan over the 256 pair sums.
    for (var offset = 1u; offset < WG; offset <<= 1u) {
        var v = scan_tmp[lid];
        if lid >= offset {
            v += scan_tmp[lid - offset];
        }
        workgroupBarrier();
        scan_tmp[lid] = v;
        workgroupBarrier();
    }

    let exclusive = scan_tmp[lid] - pair;
    if i0 < params.len {
        scan_data[i0] = exclusive;
    }
    if i0 + 1u < params.len {
        scan_data[i0 + 1u] = exclusive + a;
    }
    if lid == WG - 1u {
        scan_sums[wg.x] = scan_tmp[lid];
    }
}

// Adds the scanned block totals back, completing a multi-level scan.
@compute @workgroup_size(256)
fn add_sums(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if i < params.len {
        scan_data[i] += scan_sums[i / SCAN_BLOCK];
    }
}
