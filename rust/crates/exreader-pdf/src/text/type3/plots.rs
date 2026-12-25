// SPDX-License-Identifier: MIT
//! Reviewed glyph programs of plotting libraries and one-glyph stencil
//! subsets. Neither kind has a font program or usable character names, so
//! only the complete program identifies a glyph. The records are the
//! numeric facts of `src/pdf_type3_plots.inc` and `src/pdf_type3_text.h`.

const SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn mix(key: u64, byte: u8) -> u64 {
    (key ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
}

/// Fingerprint the operators after `d1` with normalized separators. The
/// advance and the box vary with the subset, unlike the contours.
fn outline_key(program: &[u8]) -> Option<u64> {
    let start = program.windows(2).position(|w| w == b"d1")? + 2;
    Some(
        program[start..]
            .split(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            .filter(|token| !token.is_empty())
            .fold(SEED, |key, token| {
                mix(token.iter().fold(key, |key, &b| mix(key, b)), b' ')
            }),
    )
}

/// A glyph of a plotting library in an upright unit or 1/1000 em square.
pub(super) fn upright(program: &[u8]) -> Option<char> {
    if matches!(
        program,
        b"1 0 -10 -10 10 10 d1\n" | b"278 0 0 0 0 0 d1\n0.01 0 0 0.01 0 0 cm\n"
    ) {
        return Some(' ');
    }
    let key = outline_key(program)?;
    let index = PLOTS.binary_search_by_key(&key, |row| row.0).ok()?;
    char::from_u32(PLOTS[index].1)
}

/// A complete stencil, including its dimensions and polarity. White space
/// inside inline image data is significant.
pub(super) fn stencil(program: &[u8]) -> Option<char> {
    if !STENCILS.iter().any(|row| row.1 == program.len()) {
        return None;
    }
    let key = program.iter().fold(SEED, |key, &b| mix(key, b));
    STENCILS
        .iter()
        .find(|row| row.0 == key && row.1 == program.len())
        .and_then(|row| char::from_u32(row.2))
}

const STENCILS: [(u64, usize, u32); 10] = [
    (0xd624_39fa_5f50_a55c, 385, 0x1d7d9),
    (0x8bc2_0441_64a7_a107, 393, 0x1d7d9),
    (0xf164_1331_6984_c22e, 399, 0x1d7d9),
    (0x6f1d_f394_a538_9b9c, 139, 0x3d),
    (0xdf08_f6ed_8c1d_c3cc, 196, 0x35),
    (0xe032_d354_3cea_989d, 167, 0x31),
    (0xb0fc_d94c_8575_ea0d, 192, 0x34),
    (0xcca1_6ef8_0bae_e577, 533, 0x2709),
    (0x29d3_0e94_763b_b532, 1145, 0x2709),
    (0x8ad6_8c5c_08ae_454e, 653, 0x2709),
];

#[rustfmt::skip]
const PLOTS: [(u64, u32); 80] = [
    (0x091e_b3b4_38f5_f956, 0x74), (0x09fa_72b9_8b93_6b46, 0x44),
    (0x0e36_80c1_6ae0_61aa, 0x39), (0x1115_6ede_5c30_5375, 0x73),
    (0x20d1_e255_2ef3_bc10, 0x6d), (0x2304_c588_e907_3e6f, 0x4f),
    (0x2484_c6a9_c127_a052, 0x67), (0x266e_9557_bf28_7e3b, 0x6e),
    (0x27f0_d71e_ba3f_044c, 0x65), (0x2a3e_74c4_5322_f005, 0x6c),
    (0x2ae9_b2fb_a063_6c3c, 0x6c), (0x2fe3_5e8a_556e_4343, 0x72),
    (0x3294_2a02_08a0_dffe, 0x63), (0x3548_db41_be73_c8b9, 0x67),
    (0x39ef_135f_b516_0089, 0x73), (0x3a7b_6f69_b586_d979, 0x36),
    (0x400e_1db6_81d0_45e4, 0x4a), (0x4124_787e_3bf0_02c6, 0x33),
    (0x42eb_c45a_cd1d_dd42, 0x65), (0x45fa_c9b6_370a_1d9e, 0x61),
    (0x4634_28d2_8dcf_ac28, 0x6b), (0x4a8b_07b6_bd13_b5bc, 0x6f),
    (0x4e03_69cd_6e07_32d6, 0x41), (0x4e2e_9c92_ade7_542a, 0x53),
    (0x4e9a_9d17_d0d9_cb88, 0x6c), (0x502f_6dd6_9cde_0343, 0x70),
    (0x52c1_cf46_d72e_4c5e, 0x74), (0x5614_7055_b45a_78d3, 0x69),
    (0x5b99_2e3a_0a31_1dc5, 0x70), (0x5bad_b861_fb77_9785, 0x66),
    (0x5d6e_c12c_24c1_abec, 0x76), (0x611c_0edc_18b6_14f6, 0x54),
    (0x6330_621c_0cb9_295e, 0x76), (0x6b3e_0699_78f0_92e0, 0x78),
    (0x6cb5_e23d_ef4a_f6e8, 0x2e), (0x70c3_a52a_d4ea_3384, 0x47),
    (0x7759_a065_0d4b_8a09, 0x63), (0x7a79_9e09_fefd_7428, 0x79),
    (0x7eda_4a53_1c4b_a539, 0x3a), (0x858f_7f85_8b71_dd35, 0x68),
    (0x8865_a0d8_b51c_5013, 0x64), (0x8925_c5fa_fa44_057a, 0x66),
    (0x8a90_fcd3_e4aa_4dac, 0x44), (0x8fb7_0673_1d0a_0fd8, 0x72),
    (0x9183_4c0c_d1f9_4664, 0x6e), (0x948a_eeb6_00a1_146d, 0x31),
    (0x96a1_b8be_e23c_cb11, 0x65), (0x96ec_4236_5f79_df21, 0x69),
    (0x9752_5b18_d2bc_262a, 0x74), (0x9760_bb84_2683_bdff, 0x6d),
    (0x992a_b439_8510_0514, 0x61), (0x9e7b_77ae_05da_398d, 0x37),
    (0xa555_0259_2066_1f36, 0x64), (0xa9cc_5dbe_e947_9b8f, 0x6f),
    (0xac4e_c1fd_7a05_f8a9, 0x7a), (0xaf7c_2541_e770_8c35, 0x75),
    (0xb163_b0a0_14c1_ec39, 0x2b), (0xc5f7_0658_323a_2631, 0x2212),
    (0xc70d_2cff_5975_ce85, 0x30), (0xd273_5fa6_6369_7049, 0x73),
    (0xd5c1_8802_1ad4_d24e, 0x72), (0xd5e2_32e3_d3bd_3b0d, 0x62),
    (0xd8d3_06ea_6329_6646, 0x77), (0xd9d6_601d_0f22_78d6, 0x62),
    (0xdab2_04ed_9c31_2fd9, 0x61), (0xdbd1_a319_26d5_3870, 0x75),
    (0xe2d4_48da_f555_8910, 0x4d), (0xe965_5543_e245_3949, 0x6e),
    (0xeb80_32d3_6556_481d, 0x75), (0xebfa_094c_e89e_be3d, 0x6f),
    (0xed3d_4d39_23c9_5072, 0x63), (0xeffd_091e_a917_ebb4, 0x3a),
    (0xf18b_6e80_cd13_7ed3, 0x34), (0xf197_ff8e_e805_7865, 0x43),
    (0xf33f_dbed_c937_b4e9, 0x2d), (0xf432_4fbe_8593_1f51, 0x69),
    (0xf575_47e2_48d3_5ccc, 0x70), (0xf8b5_b731_f835_eab7, 0x32),
    (0xfc65_842e_d38b_cbd9, 0x43), (0xfe6b_5c73_80d3_2cf1, 0x35),
];

#[cfg(test)]
mod tests {
    use super::{PLOTS, STENCILS, outline_key, stencil, upright};

    fn hex(field: &str) -> u64 {
        u64::from_str_radix(field.trim().trim_start_matches("0x"), 16).unwrap()
    }

    #[test]
    fn records_match_the_numeric_source() {
        let source = include_str!("../../../../../../src/pdf_type3_plots.inc");
        let rows: Vec<_> = source
            .lines()
            .filter_map(|line| line.trim().strip_prefix("{UINT64_C("))
            .map(|row| {
                let (key, scalar) = row.split_once("),").unwrap();
                (hex(key), hex(scalar.trim_end_matches("},")) as u32)
            })
            .collect();
        assert_eq!(rows, PLOTS);
        assert!(PLOTS.is_sorted_by(|a, b| a.0 < b.0));
        let source = include_str!("../../../../../../src/pdf_type3_text.h");
        for (key, length, _) in STENCILS {
            assert!(source.contains(&format!("UINT64_C(0x{key:016x}),{length},")));
        }
    }

    #[test]
    fn separators_and_metrics_do_not_change_an_outline_key() {
        let key = outline_key(b"500 0 0 0 1 1 d1\n1 2 m\n3 4 l\nf");
        assert!(key.is_some());
        assert_eq!(key, outline_key(b"600 0 0 0 9 9 d1  1 2 m\r\n3\t4 l f\n"));
        assert_ne!(key, outline_key(b"500 0 0 0 1 1 d1\n1 2 m\n3 5 l\nf"));
        assert_eq!(outline_key(b"500 0 d0 1 2 m"), None);
    }

    #[test]
    fn unlisted_programs_have_no_character() {
        assert_eq!(upright(b"1 0 -10 -10 10 10 d1\n"), Some(' '));
        assert_eq!(upright(b"1 0 -10 -10 10 10 d1\n0 0 m"), None);
        assert_eq!(upright(b""), None);
        assert_eq!(stencil(&[0; 385]), None);
        assert_eq!(stencil(b""), None);
    }
}
