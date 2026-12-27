//! Bounds must cover the last accessed word, in the correct address units.
use super::*;

const GROUP: &[u32] = &[
    0x0400009b, 8, 1, 1, // eight threads
    0x0200005f, 0x24012, // group index
    0x0200005f, 0x22072, // local id
    0x02000068, 2,
];

fn shared(stride: u32, count: u32, ops: &[u32]) -> Result<String> {
    let decl = [0x050000a0, 0x11f000, 0, stride, count];
    Ok(translate(&shader(&[GROUP, &decl, ops].concat()))?.msl)
}

#[test]
fn raw_guard_includes_the_last_loaded_and_stored_word() -> Result<()> {
    #[rustfmt::skip]
    let ops = [
        0x06000029, 0x100012, 0, 0x2400a, 0x4001, 3, // byte = gi << 3
        0x070000a6, 0x11f032, 0, 0x10000a, 0, 0x4001, 17, // store .xy
        0x070000a5, 0x100012, 1, 0x10000a, 0, 0x11f01a, 0, // load .y
        0x070000a6, 0x11f012, 0, 0x10000a, 0, 0x10000a, 1, // store .x
    ];
    let raw = |bytes| {
        translate(&shader(
            &[GROUP, &[0x0400009f, 0x11f000, 0, bytes], &ops].concat(),
        ))
    };
    let full = raw(64)?.msl;
    assert!(full.contains("g0[") && !full.contains("< 64u / 4u"));
    // The last .x is still valid. Keep both per-word store guards and the .y load guard.
    let partial = raw(60)?.msl;
    assert_eq!(partial.matches("< 60u / 4u").count(), 3);
    assert!(partial.contains(": 0u"));
    Ok(())
}

#[test]
fn structured_store_requires_aligned_offset_and_room_for_both_words() -> Result<()> {
    let emit = |mask, count| {
        #[rustfmt::skip]
        let ops = [
            0x06000001, 0x100012, 0, 0x2400a, 0x4001, mask, // offset = gi & mask
            0x080000a8, 0x11f032, 0, 0x2200a, 0x10000a, 0, 0x4001, 9,
        ];
        shared(12, count, &ops)
    };
    let aligned = emit(4, 8)?;
    assert!(!aligned.contains("if (") && aligned.contains("g0[local_id.x"));
    for guarded in [emit(5, 8)?, emit(4, 7)?] {
        assert!(guarded.contains("if (") && guarded.contains("& 3u) == 0u"));
    }
    // Aligned but extends past the record.
    let ops = [
        0x06000029, 0x100012, 0, 0x2400a, 0x4001, 2, 0x080000a8, 0x11f032, 0, 0x2200a, 0x10000a, 0,
        0x4001, 9,
    ];
    assert!(shared(12, 8, &ops)?.contains("< 8u"));
    Ok(())
}

#[test]
fn comparison_facts_are_scoped_and_shared_operands_stay_bounded() -> Result<()> {
    let mut ops = vec![0x0600004f, 0x100012, 0, 0x2400a, 0x4001, 4]; // gi < 4
    for _ in 0..16 {
        ops.extend([0x07000001, 0x100012, 0, 0x10000a, 0, 0x10000a, 0]); // p & p
    }
    let store = [0x080000a8, 0x11f012, 0, 0x2400a, 0x4001, 0, 0x4001, 9];
    ops.extend([0x0304001f, 0x10000a, 0]);
    ops.extend(store);
    ops.push(0x01000012); // else
    ops.extend(store);
    ops.push(0x01000015);
    ops.extend(store);
    let code = shared(4, 4, &ops)?;
    let (yes, rest) = code.split_once("else").context("missing branch")?;
    assert!(!yes.contains("gi < 16u / 4u"));
    assert_eq!(rest.matches("gi < 16u / 4u").count(), 2);
    Ok(())
}

#[test]
fn atomic_guards_survive_wraparound_and_short_allocations() -> Result<()> {
    let emit = |delta, count| {
        #[rustfmt::skip]
        let ops = [
            0x0600001e, 0x100012, 0, 0x2400a, 0x4001, delta,
            0x070000ad, 0x11f000, 0, 0x100006, 0, 0x4001, 1, // atomic_iadd g0[r0.x]
        ];
        shared(4, count, &ops)
    };
    let in_range = emit(1, 9)?;
    assert!(in_range.contains("atomic_fetch_add_explicit") && !in_range.contains("if ("));
    for code in [emit(1, 8)?, emit(u32::MAX, 8)?] {
        assert!(code.contains("< 32u / 4u) atomic_fetch_add_explicit"));
    }
    Ok(())
}
