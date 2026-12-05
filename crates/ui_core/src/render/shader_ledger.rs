#![cfg(test)]

struct PsoVariantLedger {
    name: &'static str,
    vertex: &'static str,
    fragment: &'static str,
    bytes_px_current: u32,
    bytes_px_target: u32,
}

const CHANNEL_BUDGET_BYTES: u32 = 68;

const PSO_VARIANT_LEDGER: [PsoVariantLedger; 2] = [
    PsoVariantLedger {
        name: "quad_uber",
        vertex: "vs_main",
        fragment: "ps_main",
        bytes_px_current: 16,
        bytes_px_target: 64,
    },
    PsoVariantLedger {
        name: "text_run",
        vertex: "vs_run",
        fragment: "ps_run",
        bytes_px_current: 64,
        bytes_px_target: 64,
    },
];

const LEGACY_FAST_PATH_LEDGER: [PsoVariantLedger; 5] = [
    PsoVariantLedger {
        name: "solid",
        vertex: "vs_quad_solid",
        fragment: "ps_quad_solid",
        bytes_px_current: 8,
        bytes_px_target: 8,
    },
    PsoVariantLedger {
        name: "rounded",
        vertex: "vs_quad_rounded",
        fragment: "ps_quad_rounded",
        bytes_px_current: 8,
        bytes_px_target: 32,
    },
    PsoVariantLedger {
        name: "shadow",
        vertex: "vs_quad_shadow",
        fragment: "ps_quad_shadow",
        bytes_px_current: 8,
        bytes_px_target: 48,
    },
    PsoVariantLedger {
        name: "clip",
        vertex: "vs_quad_clip_interp",
        fragment: "ps_quad_clip_interp",
        bytes_px_current: 56,
        bytes_px_target: 64,
    },
    PsoVariantLedger {
        name: "text_run_interp",
        vertex: "vs_run_interp",
        fragment: "ps_run_interp",
        bytes_px_current: 64,
        bytes_px_target: 64,
    },
];

#[test]
fn pso_variant_ledger_entries_are_within_channel_budget() {
    for variant in &PSO_VARIANT_LEDGER {
        assert!(
            variant.bytes_px_current <= CHANNEL_BUDGET_BYTES,
            "{} 当前取数 {} B/px 超过通道预算 {} B/px",
            variant.name,
            variant.bytes_px_current,
            CHANNEL_BUDGET_BYTES
        );
        assert!(
            variant.bytes_px_target <= CHANNEL_BUDGET_BYTES,
            "{} 目标取数 {} B/px 超过通道预算 {} B/px",
            variant.name,
            variant.bytes_px_target,
            CHANNEL_BUDGET_BYTES
        );
    }
}

#[test]
fn pso_variant_ledger_covers_uber_and_run() {
    let names: Vec<&str> = PSO_VARIANT_LEDGER
        .iter()
        .map(|variant| variant.name)
        .collect();
    assert_eq!(names, ["quad_uber", "text_run"]);
    for variant in &PSO_VARIANT_LEDGER {
        assert!(variant.vertex.starts_with("vs_"));
        assert!(variant.fragment.starts_with("ps_"));
    }
}

#[test]
fn legacy_fast_path_ledger_retained_for_behavior_test_replacement() {
    let names: Vec<&str> = LEGACY_FAST_PATH_LEDGER
        .iter()
        .map(|variant| variant.name)
        .collect();
    assert_eq!(
        names,
        ["solid", "rounded", "shadow", "clip", "text_run_interp"]
    );
    for variant in &LEGACY_FAST_PATH_LEDGER {
        assert!(variant.bytes_px_current <= CHANNEL_BUDGET_BYTES);
        assert!(variant.bytes_px_target <= CHANNEL_BUDGET_BYTES);
    }
}
