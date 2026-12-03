//! Reciprocal / inverse-square-root unit conformance: `VRCP`/`VRCPL`/`VRCPH`,
//! `VRSQ`/`VRSQL`/`VRSQH`, and `VMOV` against the hardware ROM tables and the shared
//! `div_in`/`div_out`/`div_dp` state machine
//! (n64brew, "Reality Signal Processor/CPU Core" — §Divide Instructions, §Element
//! Broadcast; SGI *Nintendo 64 Programming Manual*, ch. 3 "VU Divide Instructions").

use tendy_n64::rsp::RspCore;
use tendy_n64::rsp::lle::rcp_lut::{vmov, vrcp, vrcph, vrcpl, vrsq, vrsqh, vrsql};

const VT: u8 = 1;
const VD: u8 = 2;

fn core_with_vt(lanes: [u16; 8]) -> RspCore {
    let mut core = RspCore::new();
    core.vpr[usize::from(VT)] = lanes;
    core
}

/// Reassembles the 32-bit division result from `div_out` and the `vd[de]` lane.
fn full(core: &RspCore, de: u8) -> u32 {
    (core.div_out << 16) | u32::from(core.vpr[usize::from(VD)][usize::from(de & 7)])
}

#[test]
fn vrcp_edge_cases() {
    // Documented boundaries: zero saturates positive, -32768 saturates negative, and
    // the magnitude path uses one's-complement magnitudes.
    let cases = [
        (0x0000u16, 0x7FFF_FFFFu32),
        (0x0001, 0x7FFF_C000),
        (0xFFFF, 0x8000_3FFF),
        (0x8000, 0xFFFF_0000),
        (0x7FFF, 0x0001_0040),
        (0x4000, 0x0001_FFFF),
    ];
    for (input, expected) in cases {
        let mut core = core_with_vt([input; 8]);
        vrcp(&mut core, VD, 0, VT, 1);
        assert_eq!(full(&core, 0), expected, "VRCP({input:#06x})");
        assert_eq!(
            core.vpr[usize::from(VD)][0] as u32,
            expected & 0xFFFF,
            "VRCP({input:#06x}) low lane"
        );
        assert_eq!(core.acc_lo, [input; 8], "VRCP({input:#06x}) broadasts vt");
        assert!(!core.div_dp);
    }
}

#[test]
fn vrcp_negative_is_ones_complement_of_positive() {
    for input in [1u16, 2, 0x0100, 0x4000, 0x7FFF] {
        let mut positive = core_with_vt([input; 8]);
        vrcp(&mut positive, VD, 0, VT, 0);
        let mut negative = core_with_vt([(!input).wrapping_add(1); 8]);
        vrcp(&mut negative, VD, 0, VT, 0);
        assert_eq!(
            full(&negative, 0),
            !full(&positive, 0),
            "VRCP(-{input}) is ~VRCP({input})"
        );
    }
}

#[test]
fn vrcp_scales_inverse_linearly() {
    for input in [1u16, 2, 0x0100, 0x0800, 0x1000, 0x2000, 0x4000, 0x7FFF] {
        let mut core = core_with_vt([input; 8]);
        vrcp(&mut core, VD, 0, VT, 0);
        let out = u64::from(full(&core, 0));
        let error = (out * u64::from(input)).abs_diff(1 << 31);
        assert!(
            error * 10_000 <= (1u64 << 31) * 20,
            "VRCP({input:#06x}) = {out:#010x}: out*input differs from 2^31 by {error}"
        );
    }
}

#[test]
fn vrcph_returns_previous_high_half_and_latches() {
    let mut core = core_with_vt([0x7FFF; 8]);
    vrcp(&mut core, VD, 0, VT, 0);
    assert_eq!(core.div_out, 0x0001);

    core.vpr[usize::from(VD)][1] = 0xDEAD;
    vrcph(&mut core, VD, 3, VT, 2);
    assert_eq!(core.vpr[usize::from(VD)][3], 0x0001);
    assert_eq!(
        core.vpr[usize::from(VD)][1],
        0xDEAD,
        "other lanes untouched"
    );
    assert!(core.div_dp);
    assert_eq!(core.div_in, 0x7FFF);
    assert_eq!(core.acc_lo, [0x7FFF; 8]);

    // A negative result returns its sign-extended high half, truncated to 16 bits.
    let mut core = core_with_vt([0xFFFF; 8]);
    vrcp(&mut core, VD, 0, VT, 0);
    assert_eq!(core.div_out, 0xFFFF_8000);
    vrcph(&mut core, VD, 0, VT, 0);
    assert_eq!(core.vpr[usize::from(VD)][0], 0x8000);
}

#[test]
fn vrcp_double_precision_uses_latched_high_half() {
    let mut core = core_with_vt([0x0001, 0, 0, 0, 0, 0, 0, 0]);
    vrcph(&mut core, VD, 0, VT, 0);
    assert!(core.div_dp, "VRCPH arms the double-precision latch");

    core.vpr[usize::from(VT)] = [0x0000; 8];
    vrcpl(&mut core, VD, 1, VT, 0);
    assert_eq!(full(&core, 1), 0x0000_7FFF, "1 / 0x0001_0000");
    assert!(!core.div_dp, "VRCPL consumes the latch");

    // Low half participates in the 32-bit input.
    let mut core = core_with_vt([0x0001; 8]);
    vrcph(&mut core, VD, 0, VT, 0);
    core.vpr[usize::from(VT)] = [0x8000; 8];
    vrcpl(&mut core, VD, 2, VT, 0);
    assert_eq!(full(&core, 2), 0x0000_5555, "1 / 0x0001_8000");

    // Without a latch, VRCPL falls back to the 16-bit operand.
    let mut core = core_with_vt([0x4000; 8]);
    vrcpl(&mut core, VD, 0, VT, 0);
    assert_eq!(full(&core, 0), 0x0001_FFFF, "1 / 0x4000 without latch");
    assert!(!core.div_dp);
}

#[test]
fn vrsq_edge_cases_and_shift_parity() {
    let cases = [
        (0x0000u16, 0x7FFF_FFFFu32),
        (0x0001, 0x7FFF_C000),
        (0xFFFF, 0x8000_3FFF),
        (0x8000, 0xFFFF_0000),
        // Both RSQ ROM halves: 0x4000/0x1000 normalise with an odd shift count,
        // 0x2000/0x0800 with an even one.
        (0x4000, 0x00FF_FF80),
        (0x1000, 0x01FF_FF00),
        (0x2000, 0x016A_0900),
        (0x0800, 0x02D4_1200),
    ];
    for (input, expected) in cases {
        let mut core = core_with_vt([input; 8]);
        vrsq(&mut core, VD, 0, VT, 1);
        assert_eq!(full(&core, 0), expected, "VRSQ({input:#06x})");
        assert!(!core.div_dp);
    }

    let mut positive = core_with_vt([0x0001; 8]);
    vrsq(&mut positive, VD, 0, VT, 0);
    let mut negative = core_with_vt([0xFFFF; 8]);
    vrsq(&mut negative, VD, 0, VT, 0);
    assert_eq!(full(&negative, 0), !full(&positive, 0));
}

#[test]
fn vrsq_is_inverse_square_root() {
    for input in [1u16, 2, 0x0100, 0x0800, 0x1000, 0x2000, 0x4000] {
        let mut core = core_with_vt([input; 8]);
        vrsq(&mut core, VD, 0, VT, 0);
        let out = u128::from(full(&core, 0));
        let error = (out * out * u128::from(input)).abs_diff(1u128 << 62);
        assert!(
            error * 10_000 <= (1u128 << 62) * 20,
            "VRSQ({input:#06x}) = {out:#010x}: out^2*input differs from 2^62 by {error}"
        );
    }
}

#[test]
fn vrsq_double_precision_and_latch_sharing() {
    let mut core = core_with_vt([0x0001; 8]);
    vrsqh(&mut core, VD, 0, VT, 0);
    assert!(core.div_dp);
    core.vpr[usize::from(VT)] = [0x0000; 8];
    vrsql(&mut core, VD, 1, VT, 0);
    assert_eq!(full(&core, 1), 0x007F_FFC0, "1 / sqrt(0x0001_0000)");
    assert!(!core.div_dp);

    let mut core = core_with_vt([0x0001; 8]);
    vrsqh(&mut core, VD, 0, VT, 0);
    core.vpr[usize::from(VT)] = [0x8000; 8];
    vrsql(&mut core, VD, 2, VT, 0);
    assert_eq!(full(&core, 2), 0x0068_82C0, "1 / sqrt(0x0001_8000)");

    // The latch is shared with the reciprocal path: VRSQH then VRCPL.
    let mut core = core_with_vt([0x0002; 8]);
    vrsqh(&mut core, VD, 0, VT, 0);
    core.vpr[usize::from(VT)] = [0x0000; 8];
    vrcpl(&mut core, VD, 0, VT, 0);
    assert_eq!(
        full(&core, 0),
        0x0000_3FFF,
        "VRCPL consumes a VRH-latched input"
    );
    assert!(!core.div_dp);
}

#[test]
fn vmov_copies_one_lane_and_loads_acc() {
    let mut core = RspCore::new();
    core.vpr[usize::from(VT)] = [10, 11, 12, 13, 14, 15, 16, 17];
    core.vpr[usize::from(VD)] = [0xAA; 8];

    vmov(&mut core, VD, 3, VT, 0);
    assert_eq!(
        core.vpr[usize::from(VD)],
        [0xAA, 0xAA, 0xAA, 13, 0xAA, 0xAA, 0xAA, 0xAA],
        "only lane 3 changes"
    );
    assert_eq!(core.acc_lo, [10, 11, 12, 13, 14, 15, 16, 17]);

    // Quarter broadcast [v0,v0,v2,v2,v4,v4,v6,v6]: lane 5 receives v4.
    vmov(&mut core, VD, 5, VT, 2);
    assert_eq!(core.vpr[usize::from(VD)][5], 14);
    assert_eq!(
        core.vpr[usize::from(VD)][3],
        13,
        "unrelated lanes untouched"
    );
    assert_eq!(core.acc_lo, [10, 10, 12, 12, 14, 14, 16, 16]);

    // Scalar broadcast: element 13 broadcasts vt[5] everywhere.
    vmov(&mut core, VD, 2, VT, 13);
    assert_eq!(core.vpr[usize::from(VD)][2], 15);
    assert_eq!(core.acc_lo, [15; 8]);
}

#[test]
fn div_dp_latch_lifecycle() {
    let mut core = core_with_vt([0x0001; 8]);
    assert!(!core.div_dp);

    vrcph(&mut core, VD, 0, VT, 0);
    assert!(core.div_dp);
    vrcp(&mut core, VD, 0, VT, 0);
    assert!(!core.div_dp, "VRCP clears the latch");

    vrsqh(&mut core, VD, 0, VT, 0);
    assert!(core.div_dp);
    vrsq(&mut core, VD, 0, VT, 0);
    assert!(!core.div_dp, "VRSQ clears the latch");
}
