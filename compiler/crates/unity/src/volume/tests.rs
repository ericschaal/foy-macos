//! A masked 3D composite using unrelated texture and sampler slots.
use super::*;
use anyhow::Context;

fn textures() -> [Binding; 3] {
    [("Mask", 1, 6, 4), ("Fog", 7, 2, 6), ("_MainTex", 5, 4, 4)].map(
        |(name, index, extra, texture)| Binding {
            name: name.into(),
            kind: TEXTURE,
            index,
            extra,
            texture,
        },
    )
}

fn fragment() -> Sequence<'static> {
    Sequence {
        count: 4,
        decls: vec![
            &[0x0300005a, SAMPLER, 6],
            &[0x0300005a, SAMPLER, 2],
            &[0x0300005a, SAMPLER, 4],
            &[0x04001858, 0x00107000, 1, 0x5555],
            &[0x04002858, 0x00107000, 7, 0x5555],
            &[0x04001858, 0x00107000, 5, 0x5555],
            &[0x03001062, 0x00101032, 1],
            &[0x03000065, 0x001020f2, 0],
        ],
        body: vec![
            &[0x09000045, 0x001000f2, 3, UV, 1, RESOURCE, 1, SAMPLER, 6],
            &[0x07000031, 0x00100022, 3, 0x0010000a, 3, 0x4001, 0x3f000000],
            &[0x0304000d, 0x0010001a, 3], // discard_nz r3.y
            // Reuse the mask register for the fog coordinates.
            &[0x05000036, 0x00100042, 3, 0x4001, 0x3f000000],
            &[0x05000036, 0x00100032, 3, UV, 1],
            &[
                0x09000045, 0x001000f2, 0, TEMP_RGB, 3, RESOURCE, 7, SAMPLER, 2,
            ],
            &[0x09000045, 0x001000f2, 2, UV, 1, RESOURCE, 5, SAMPLER, 4],
            &[
                0x09000032, 0x00102072, 0, TEMP_RGB, 2, TEMP_A, 0, TEMP_RGB, 0,
            ],
            &[0x05000036, 0x00102082, 0, 0x4001, 0x3f800000],
        ],
    }
}

#[test]
fn rejected_pixels_keep_source_rgba_without_branching_around_texture_samples() -> Result<()> {
    for (discard, yes, no) in [(0x0304000d, 2, 5), (0x0300000d, 5, 2)] {
        let mut pass = fragment();
        let predicate = [discard, 0x0010001a, 3];
        pass.body[2] = &predicate;
        let original = pass.body.clone();
        let instructions = composite(pass, &textures().each_ref()).context("expected composite")?;
        let mut rows = instructions.iter().map(Vec::as_slice);
        assert!(rows.clone().all(|row| !matches!(op(row), 13 | 31)));
        assert!(
            rows.clone()
                .filter(|row| op(row) == 69)
                .eq(original.iter().copied().filter(|row| op(row) == 69))
        );
        assert!(rows.any(|r| r == [0x05000036, 0x00100012, 4, 0x0010001a, 3]));
        let tail = &instructions[instructions.len() - 4..];
        assert_eq!(tail[0][3..], original[7][3..]);
        assert_eq!(tail[1][3..], original[8][3..]);
        assert_eq!(
            tail[2],
            [
                0x09000037, 0x001020f2, 0, 0x00100006, 4, TEMP_RGBA, yes, TEMP_RGBA, no
            ]
        );
        assert_eq!(tail[3], RET);
    }
    Ok(())
}

#[test]
fn leave_other_pixel_programs_and_bindings_alone() {
    let bindings = textures();
    for (index, word, replacement) in [
        (2, 1, 0x0010000a), // discard tests a different lane
        (4, 3, 0x00101016), // altered volume coordinates
        (6, 3, 0x00101016), // altered scene coordinates
        (7, 5, 0x00100006), // different blend factor
        (8, 4, 0),          // transparent output
    ] {
        let mut pass = fragment();
        let mut row = pass.body[index].to_vec();
        row[word] = replacement;
        pass.body[index] = &row;
        assert!(composite(pass, &bindings.each_ref()).is_none());
    }
    for extra in [
        &RET[..],
        &[0x0304000d, 0x0010001a, 3],
        &[0x0304001f, 0x0010001a, 3],
    ] {
        let mut pass = fragment();
        pass.body.insert(3, extra);
        assert!(composite(pass, &bindings.each_ref()).is_none());
    }
    let mut invalid = bindings.clone();
    invalid[1].texture = 4;
    assert!(composite(fragment(), &invalid.each_ref()).is_none());
    let mut aliased = bindings;
    aliased[2].index = aliased[0].index;
    assert!(composite(fragment(), &aliased.each_ref()).is_none());
}

#[test]
fn partial_or_dynamic_draw_state_disables_full_overwrite() {
    let mut pass = SerializedPass {
        program_mask: passes::GRAPHICS,
        ..Default::default()
    };
    let state = &mut pass.state;
    state.z_test.val = 8.;
    state.rt_blend0.src_blend.val = 1.;
    state.rt_blend0.src_blend_alpha.val = 1.;
    state.rt_blend0.col_mask.val = 15.;
    state.stencil_op.comp.val = 8.;
    state.stencil_op_front.comp.val = 8.;
    state.stencil_op_back.comp.val = 8.;
    assert!(full_overwrite(&pass));
    let changes: [fn(&mut SerializedPass); 6] = [
        |p| p.has_instancing_variant = true,
        |p| p.state.z_write.val = 1.,
        |p| p.state.z_test.name = "dynamic".into(),
        |p| p.state.rt_blend0.dest_blend.val = 1.,
        |p| p.state.rt_blend0.col_mask.val = 7.,
        |p| p.state.stencil_op_front.pass.val = 2.,
    ];
    for change in changes {
        let mut modified = pass.clone();
        change(&mut modified);
        assert!(!full_overwrite(&modified));
    }
}
