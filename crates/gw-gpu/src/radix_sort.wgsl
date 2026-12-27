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

// One bit per thread for each digit while ranking a tile:
// digit_masks[digit * 8 + thread / 32]; then the block's keys and values in
// digit order.
var<workgroup> digit_masks: array<atomic<u32>, 2048>;
// While ranking, the block's keys of each digit so far; then where the
// digit's keys start in the block.
var<workgroup> digit_count: array<u32, 256>;
// Where the block's keys of each digit go, less where they start in the
// block (so that adding a key's place in the block gives its slot).
var<workgroup> digit_base: array<u32, 256>;

// Writes the block's keys and values to their sorted slots. First each key
// is ranked among the block's keys of the same digit, a tile of WG at a
// time (lower threads, earlier keys, first: that keeps the sort stable).
// Then the block is put in digit order in workgroup memory and written out
// from there, so that neighbouring threads write neighbouring slots of a
// digit's run: written straight from the ranking, a tile held about one
// key per digit, and nearly every key took a memory transaction of its own.
@compute @workgroup_size(256)
fn scatter(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let n = sort_len[0];
    let start = wg.x * BLOCK;
    let in_block = min(n - start, BLOCK);
    // After the scan, hist holds this block's first slot for each digit.
    digit_base[lid] = hist[lid * num_blocks() + wg.x];
    digit_count[lid] = 0u;
    for (var w = 0u; w < 8u; w++) {
        atomicStore(&digit_masks[lid * 8u + w], 0u);
    }
    workgroupBarrier();

    let word = lid / 32u;
    let bit = 1u << (lid % 32u);
    // This thread's key of each tile, and its place among the block's keys
    // of its digit.
    var keys: array<u32, TILES>;
    var ranks: array<u32, TILES>;
    for (var t = 0u; t < TILES; t++) {
        let i = t * WG + lid;
        let valid = i < in_block;
        var digit = 0u;
        if valid {
            keys[t] = keys_in[start + i];
            digit = (keys[t] >> params.shift) & 0xffu;
            atomicOr(&digit_masks[digit * 8u + word], bit);
        }
        workgroupBarrier();

        // The tile's keys of this digit: those before this one (lower
        // threads) give its rank, those after say whether it's the last.
        var before = 0u;
        var total = 0u;
        var after = 0u;
        if valid {
            for (var w = 0u; w < 8u; w++) {
                let mask = atomicLoad(&digit_masks[digit * 8u + w]);
                total += countOneBits(mask);
                if w < word {
                    before += countOneBits(mask);
                } else if w == word {
                    before += countOneBits(mask & (bit - 1u));
                    after = mask & ~(bit | (bit - 1u));
                } else {
                    after |= mask;
                }
            }
            ranks[t] = digit_count[digit] + before;
        }
        workgroupBarrier();

        // The digit's last key of the tile counts the tile's and clears the
        // masks for the next.
        if valid && after == 0u {
            digit_count[digit] += total;
            for (var w = 0u; w < 8u; w++) {
                atomicStore(&digit_masks[digit * 8u + w], 0u);
            }
        }
        workgroupBarrier();
    }

    // Where each digit's keys start in the block: an exclusive scan of the
    // counts (Hillis-Steele, inclusive, less the digit's own).
    let own = digit_count[lid];
    scan_tmp[lid] = own;
    workgroupBarrier();
    for (var offset = 1u; offset < WG; offset <<= 1u) {
        var v = scan_tmp[lid];
        if lid >= offset {
            v += scan_tmp[lid - offset];
        }
        workgroupBarrier();
        scan_tmp[lid] = v;
        workgroupBarrier();
    }
    let first = scan_tmp[lid] - own;
    digit_count[lid] = first;
    // Wraps for digits whose keys start later in the block than their
    // slots do; adding the place in the block wraps back.
    digit_base[lid] -= first;
    workgroupBarrier();

    // The keys in digit order, then out to their slots.
    var places: array<u32, TILES>;
    for (var t = 0u; t < TILES; t++) {
        if t * WG + lid < in_block {
            let digit = (keys[t] >> params.shift) & 0xffu;
            places[t] = digit_count[digit] + ranks[t];
            atomicStore(&digit_masks[places[t]], keys[t]);
        }
    }
    workgroupBarrier();
    var slots: array<u32, TILES>;
    for (var t = 0u; t < TILES; t++) {
        let j = t * WG + lid;
        if j < in_block {
            let key = atomicLoad(&digit_masks[j]);
            slots[t] = digit_base[(key >> params.shift) & 0xffu] + j;
            keys_out[slots[t]] = key;
        }
    }
    workgroupBarrier();

    // The values the same way: each to where its key went.
    for (var t = 0u; t < TILES; t++) {
        let i = t * WG + lid;
        if i < in_block {
            atomicStore(&digit_masks[places[t]], vals_in[start + i]);
        }
    }
    workgroupBarrier();
    for (var t = 0u; t < TILES; t++) {
        if t * WG + lid < in_block {
            vals_out[slots[t]] = atomicLoad(&digit_masks[t * WG + lid]);
        }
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
