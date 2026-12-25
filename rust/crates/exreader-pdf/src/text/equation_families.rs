// SPDX-License-Identifier: MIT
//! Family-bound scalar records from src/pdf_verified_text.inc for the
//! embedded equation fonts supported by the text interpreter.
//! Columns: relative outline, native advance, exact PDF family, Unicode.
pub(super) static SHAPES: &[(u64, u16, &str, u32)] = &[
    (0x0598_f37f_b669_0d34, 1_158, "CambriaMath", 0x0076),
    (0x0a9e_728b_6490_1e07, 1_466, "CambriaMath", 0x0044),
    (0x0b35_6b99_9e79_01ed, 1_290, "Cambria", 0x006f),
    (0x0fdd_be9c_bda8_2efe, 406, "LMMathItalic10-Regular", 0x03f5),
    (0x1476_6e4a_ed4a_6b7a, 1_161, "CambriaMath", 0x02c6),
    (0x17d7_b9b1_fdfc_669c, 558, "Cambria", 0x2212),
    (0x18f5_9ca1_3bea_a4ca, 817, "CambriaMath", 0x005b),
    (0x1eb4_5708_5300_d66a, 729, "CambriaMath", 0x005d),
    (0x1f00_b077_2c58_4ff6, 1_548, "CambriaMath", 0x004e),
    (0x1f29_605b_b3d5_e89d, 1_502, "CambriaMath", 0x0029),
    (0x21da_1b80_c9f3_58a4, 1_721, "Cambria", 0x004e),
    (0x23e9_877e_96f3_cd4b, 1_020, "CambriaMath", 0x007d),
    (0x23f3_bcca_6e23_4ef2, 729, "CambriaMath", 0x005b),
    (0x26d3_f4ed_f8cc_65e7, 1_352, "CambriaMath", 0x03c0),
    (0x2744_401e_f648_49fe, 1_572, "CambriaMath", 0x221a),
    (0x2a93_8411_3c47_5a3c, 1_437, "CambriaMath", 0x004b),
    (0x2cc3_fd6d_c95b_4d90, 1_490, "CambriaMath", 0x2212),
    (0x2dfa_51f4_7b39_bc0a, 1_225, "Cambria", 0x1_d7d1),
    (0x3098_8f91_807a_c317, 793, "CambriaMath", 0x007b),
    (0x30fb_063d_7081_29ec, 868, "CambriaMath", 0x007b),
    (0x394a_2a6d_7907_1d0a, 232, "txexs", 0x007c),
    (0x39ba_8dac_d231_833b, 1_915, "CambriaMath", 0x006d),
    (0x3a31_177e_1662_ece0, 1_356, "CambriaMath", 0x0041),
    (0x3a7b_376a_59b9_ff51, 666, "CMEX10", 0x2191),
    (0x41bd_1259_c156_3340, 1_490, "CambriaMath", 0x002b),
    (0x4654_88be_ba93_016a, 1_083, "CambriaMath", 0x2016),
    (0x4a14_6902_1c55_75c4, 778, "CMSY10", 0x227b),
    (0x4a2d_3462_d168_43ca, 1_390, "Cambria", 0x0056),
    (0x515f_cdce_df25_d278, 812, "CambriaMath", 0x007b),
    (0x51b9_57c4_5076_72b8, 1_264, "Cambria", 0x23df),
    (0x54df_025c_8773_c3c3, 793, "CambriaMath", 0x007d),
    (0x59a5_50c0_43ea_8b71, 1_275, "CambriaMath", 0x0075),
    (0x5b7d_0457_ce14_3123, 1_545, "CambriaMath", 0x0042),
    (0x5d97_97bd_16dd_4e23, 777, "CMSY10", 0x227b),
    (0x5e3c_1ca0_8412_62da, 724, "Cambria", 0x004a),
    (0x5e83_81a8_4466_f2b6, 500, "MSAM10", 0x2212),
    (0x61a7_be1c_36ce_d0cd, 801, "CambriaMath", 0x02dc),
    (0x6aa0_d72d_d61c_abca, 1_396, "CambriaMath", 0x0042),
    (0x6e0d_c8ce_df1a_ca7f, 1_020, "CambriaMath", 0x007b),
    (0x6fd1_9a50_0fc2_a3a0, 1_676, "CambriaMath", 0x0077),
    (0x74de_d75b_c36d_f012, 817, "CambriaMath", 0x005d),
    (0x75ff_d763_1cd9_b190, 1_530, "CambriaMath", 0x002b),
    (0x7a57_f83e_249b_bf4d, 1_502, "CambriaMath", 0x0028),
    (0x7c30_6077_8ae0_c263, 1_389, "CambriaMath", 0x0042),
    (0x7e57_7770_9b51_2378, 1_161, "CambriaMath", 0x02dc),
    (0x806b_6d23_b22f_da7a, 850, "CambriaMath", 0x0028),
    (0x8185_a601_671e_943b, 329, "LMMathSymbols7-Regular", 0x2032),
    (0x8218_1483_ca62_c2a0, 868, "CambriaMath", 0x007d),
    (0x8234_d32e_88b1_8878, 800, "CambriaMath", 0x0049),
    (0x8391_4e43_4695_3d6c, 500, "MSAM10", 0x2192),
    (0x840c_7982_a183_3e3a, 1_647, "CambriaMath", 0x29f8),
    (0x8661_92cc_a270_be3d, 1_279, "CambriaMath", 0x0061),
    (0x8783_38c1_d733_8ed1, 1_273, "CambriaMath", 0x0068),
    (0x893f_af4b_1111_da18, 1_322, "CambriaMath", 0x007d),
    (0x8aaa_5a54_4d17_2a40, 748, "CambriaMath", 0x005d),
    (0x8af4_423e_e7df_e688, 1_530, "CambriaMath", 0x2212),
    (0x8d57_5a45_59bd_18cb, 1_629, "CambriaMath", 0x0044),
    (0x8f02_10c0_ee8d_12c1, 420, "CambriaMath", 0x002c),
    (0x90f6_9201_5586_d6a3, 1_027, "CMSY9", 0x25cb),
    (0x9498_fc8b_27dc_bc1e, 674, "Cambria", 0x007c),
    (0x98b2_b1ca_d84a_ebb6, 863, "CambriaMath", 0x005b),
    (0x9d89_5ad0_e066_1d05, 1_225, "Cambria", 0x1_d7d2),
    (0x9fe6_1948_f126_6744, 748, "CambriaMath", 0x005b),
    (0xa3b6_49dc_28ac_b8e1, 1_311, "CambriaMath", 0x0045),
    (0xa689_c735_766e_52a1, 1_330, "CambriaMath", 0x006e),
    (0xa968_e0a0_ba9d_9196, 886, "Cambria", 0x0049),
    (0xada8_fbe2_cc23_507a, 776, "CambriaMath", 0x005d),
    (0xb3f6_ae1d_fe1d_6ea6, 863, "CambriaMath", 0x005d),
    (0xbc4a_dd75_b174_68d8, 1_885, "Cambria", 0x23df),
    (0xbc4a_dd75_b174_68d8, 1_885, "CambriaMath", 0x23df),
    (0xbfe3_8dfe_8c35_e8f8, 1_500, "Cambria", 0x00af),
    (0xbfe3_8dfe_8c35_e8f8, 1_500, "CambriaMath", 0x23af),
    (0xbff2_ecb2_d355_ad2a, 1_099, "CambriaMath", 0x0063),
    (0xc1bf_58c7_1fc0_da12, 776, "CambriaMath", 0x005d),
    (0xc234_6005_fe84_3b3b, 987, "CambriaMath", 0x004a),
    (0xc41f_e843_040c_3f0e, 1_305, "CambriaMath", 0x1_d445),
    (0xc4b7_0fd4_188e_41c5, 1_411, "CambriaMath", 0x0052),
    (0xc8d9_cd77_16d0_fac0, 1_566, "CambriaMath", 0x221a),
    (0xcdad_7562_dd65_f130, 1_322, "CambriaMath", 0x007b),
    (0xd5c5_9f1a_44c5_929d, 1_132, "CambriaMath", 0x0053),
    (0xd64c_c077_dcb0_6765, 1_637, "Cambria", 0x004b),
    (0xd9f1_fc6f_59b7_e400, 1_229, "CambriaMath", 0x0066),
    (0xdb63_b633_fbd4_7501, 1_519, "CambriaMath", 0x0041),
    (0xe2b5_2572_cb22_f2f9, 1_339, "CambriaMath", 0x0047),
    (0xe63c_febe_ecf0_0555, 1_233, "CambriaMath", 0x03b7),
    (0xe82e_ed09_c74d_49cc, 1_111, "CMEX10", 0x2299),
    (0xea4c_a44a_8659_fb1b, 1_494, "CambriaMath", 0x0398),
    (0xee30_b6bc_7ca0_f63c, 1_089, "CambriaMath", 0x1_d43f),
    (0xf02c_2d50_a925_3f27, 1_713, "Cambria", 0x23df),
    (0xf02c_2d50_a925_3f27, 1_713, "CambriaMath", 0x23df),
    (0xf2f6_bd23_46fb_2404, 1_289, "CambriaMath", 0x0070),
    (0xf4df_898c_9fe2_2180, 1_111, "CambriaMath", 0x0065),
    (0xf7dd_50f1_5597_d476, 413, "CMMI8", 0x266e),
    (0xf815_fad0_073a_3a43, 1_206, "CambriaMath", 0x006f),
    (0xf832_b1d9_3dee_08ff, 1_713, "Cambria", 0x23df),
    (0xf832_b1d9_3dee_08ff, 1_713, "CambriaMath", 0x23df),
    (0xfbf1_7b7b_bd33_6671, 850, "CambriaMath", 0x0029),
    (0xfe66_00fc_8e22_663b, 1_588, "Cambria", 0x004f),
];

#[test]
fn equation_families_match_the_reviewed_source() {
    let source = include_str!("../../../../../src/pdf_verified_text.inc");
    let names: Vec<_> = source
        .split_once("verified_families[]={")
        .unwrap()
        .1
        .split_once("};")
        .unwrap()
        .0
        .lines()
        .map(str::trim)
        .filter_map(|n| n.strip_prefix('"')?.strip_suffix("\","))
        .collect();
    let supported = [
        "Cambria",
        "CambriaMath",
        "CMEX10",
        "CMMI8",
        "CMSY10",
        "CMSY9",
        "LMMathItalic10-Regular",
        "LMMathSymbols7-Regular",
        "MSAM10",
        "txexs",
    ];
    let records = source
        .split_once("verified_shapes[]={")
        .unwrap()
        .1
        .split_once("};")
        .unwrap()
        .0
        .lines()
        .map(str::trim)
        .filter_map(|s| s.strip_prefix("{UINT64_C(0x"))
        .filter_map(|s| {
            let (hex, rest) = s.split_once("),").unwrap();
            let mut fields = rest.trim_end_matches("},").split(',');
            let width: u16 = fields.next().unwrap().parse().unwrap();
            let family = names[fields.next().unwrap().parse::<usize>().unwrap()];
            let cp = u32::from_str_radix(&fields.next().unwrap()[2..], 16).unwrap();
            supported
                .contains(&family)
                .then(|| (u64::from_str_radix(hex, 16).unwrap(), width, family, cp))
        });
    assert!(SHAPES.iter().copied().eq(records));
    assert!(SHAPES.windows(2).all(|p| p[0].0 <= p[1].0));
}
